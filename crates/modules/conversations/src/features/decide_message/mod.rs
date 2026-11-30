//! `conversations.decide_message` — the model pass over each new inbound
//! message: the triage questions in one `decide` call
//! (`campbooks_ai::decide::strategy::Model`), every answer stored in
//! `decisions` with the policy applied. Under the shipped policy the
//! model's answers act where the eval shows they hold (ADR 0018): an
//! accepted stream answer places the conversation (stream source `model`)
//! when the message is its first inbound one and nobody placed it yet, and
//! accepted answers raise its need.
//!
//! Skipped when the `decide` role is not configured or has not passed its
//! answers check (`campbooks_ai::decide::check`), for messages sent before
//! the backfill window (`CAMPBOOKS_CONVERSATIONS__DECIDE_BACKFILL_DAYS`),
//! and for messages a checked model already answered (a replayed delivery).
//! The model reads whose inbox the message is in: the inbox's address and
//! name, and whether several members read it.
//!
//! `conversations.decide_backlog` is the same pass for one stored message,
//! enqueued by the needs backfill (`backfill_needs`) for recent mail that a
//! trusted model never answered, or answered before a triage question was
//! added: mail stored before the upgrade to the facts (ADR 0018), or before
//! the money question (campbooks-cloud#167) or the dated-thing question
//! (campbooks-cloud#42). It asks every question again;
//! the checked answers already stored are kept, and only the missing ones
//! are added. A backlog pass waits while the answers check has not
//! run or the provider did not answer it (about a day at most); when the
//! check failed on the model's answers, the backfill queues nothing.
//! With the catalogue on, a backlog message whose triage answers are all on
//! record but which has no `next_move` answer (mail stored before whose
//! move it is was asked, campbooks-cloud#293) is asked only the move
//! questions: its other questions are not asked again.
//!
//! Every pass's call counts against the workspace's daily AI limit
//! (`campbooks_ai::usage`, campbooks-cloud#152). Over the limit the pass
//! stores nothing, as when no model is configured, and the message keeps
//! what was decided when it was stored (the facts, taught rules); it is not
//! re-queued. When the call cannot be counted, it is not made and the job
//! retries.

use std::{borrow::Cow, sync::Arc};

use campbooks_ai::{
    Gateway,
    decide::{
        Question,
        check::{AnswersCheck, CheckOutcome},
        signals::{
            actions::{action_questions, likelihoods},
            email::{Attachment, Envelope, Recipient, triage_questions},
            is_tolerant,
            moves::{move_questions, next_move_question},
        },
        strategy::Strategy,
    },
    usage::Scope,
};
use campbooks_kernel::{
    Event, EventConsumer, JobContext, JobError, JobHandler, blobs::BlobRef, db::BeginFor as _,
    tenancy::WorkspaceId,
};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    config::{ActionSettings, MoveSettings},
    domain::{
        actions,
        blobs::{cut, words},
        conversation::{Changed, provider_message_ids},
        decide::{ENVELOPE_BODY_BYTES, ENVELOPE_BUDGET, MessageParts, PURPOSE, Source, envelope},
        decisions::Recorded,
        needs::{self, NeedSettings},
        plain_text::Quotes,
        policy::Policy,
        redact,
        streams::{self, Inbound, sort_first_inbound},
        tracked,
    },
    events::{Change, MessageReceived, Origin},
    ingest::Headers,
    model::{Address, ConversationId, InboxId, MessageId, StreamSource},
    tracking,
};

/// How long a backlog pass waits for the answers check's first run.
const CHECK_PENDING_RETRY: std::time::Duration = std::time::Duration::from_mins(2);
/// How long a backlog pass waits when the provider did not answer the
/// check: the check runs again on this cadence.
const CHECK_UNAVAILABLE_RETRY: std::time::Duration = campbooks_ai::decide::check::RECHECK_FAILED;

/// The model the pass asks: the `decide` role's strategy and, when it is
/// the role's, its gateway (whose answers check says whether to ask).
#[derive(Clone)]
pub struct ModelPass {
    strategy: Arc<dyn Strategy>,
    gateway: Option<Gateway>,
}

impl ModelPass {
    /// A pass asking `strategy`; `gateway` is the `decide` role it calls,
    /// when it does.
    pub fn new(strategy: Arc<dyn Strategy>, gateway: Option<Gateway>) -> Self {
        Self { strategy, gateway }
    }

    /// Whether its answers may be used now: a strategy given in place of the
    /// role always; the role while its last answers check passed.
    fn trusted(&self) -> bool {
        self.gateway.as_ref().is_none_or(Gateway::answers_trusted)
    }

    /// How long to wait before its answers may be trusted, when they may
    /// soon be: the check has not run yet, or the provider did not answer it
    /// (down, overloaded) and it runs again shortly.
    fn wait_for_check(&self) -> Option<std::time::Duration> {
        match self.gateway.as_ref()?.answers_check() {
            AnswersCheck::Pending => Some(CHECK_PENDING_RETRY),
            AnswersCheck::Done(report) if report.outcome == CheckOutcome::Unavailable => {
                Some(CHECK_UNAVAILABLE_RETRY)
            }
            AnswersCheck::Done(_) => None,
        }
    }

    /// Whether the role's last answers check failed on its answers: they
    /// are not used, so there is no point asking. A provider that did not
    /// answer the check is not refused: it may be back shortly.
    pub fn refused(&self) -> bool {
        self.gateway.as_ref().is_some_and(|g| {
            matches!(g.answers_check(), AnswersCheck::Done(report)
                if report.outcome == CheckOutcome::Failed)
        })
    }
}

/// When a message counts as answered already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answered {
    /// A checked model answered any question about it (a live delivery,
    /// replayed).
    Any,
    /// A checked model answered every triage question about it (the
    /// backlog, after a question was added).
    Every,
}

/// How one pass over a message ended.
enum Passed {
    /// Answered and stored, or nothing to do.
    Done,
    /// The model's answers are not trusted (its check failed or has not
    /// run): nothing stored.
    NotTrusted,
}

/// What every model pass shares: the model, the window, the policy and the
/// need settings.
struct Pass {
    model: Option<ModelPass>,
    backfill: TimeDelta,
    policy: Policy,
    needs: NeedSettings,
    /// The action catalogue (campbooks-cloud#166): off unless configured.
    actions: ActionSettings,
    /// Whose move it is (campbooks-cloud#293): off unless configured, and
    /// apart from the catalogue.
    moves: MoveSettings,
}

impl Pass {
    /// The questions asked about `envelope`: the triage questions, then,
    /// with whose move it is on, those ([`Self::moves`]), then, with the
    /// catalogue on, the catalogue's own (each in a slot of its own). With
    /// both off, exactly the triage questions.
    fn asked(&self, triage: &[Question], envelope: &Envelope) -> Vec<Question> {
        let mut asked = triage.to_vec();
        asked.extend(self.moves(envelope));
        if self.actions.enabled {
            asked.extend(action_questions(envelope));
        }
        asked
    }

    /// The questions about whose move it is that `asked` adds to triage: the
    /// ones recorded with the triage answers (their own switch,
    /// campbooks-cloud#293, #372). None with it off.
    fn moves(&self, envelope: &Envelope) -> Vec<Question> {
        if self.moves.enabled {
            move_questions(envelope)
        } else {
            Vec::new()
        }
    }

    /// The envelope the catalogue's facts read: its attachments are the
    /// message's files only, never an image its body shows (a signature
    /// logo), so Open attachment is never asked or rated for one. With the
    /// catalogue off, the envelope as it is, and nothing more is read.
    async fn facts<'a>(
        &self,
        ctx: &JobContext,
        workspace: WorkspaceId,
        message: MessageId,
        envelope: &'a Envelope,
    ) -> Result<Cow<'a, Envelope>, JobError> {
        if !self.actions.enabled {
            return Ok(Cow::Borrowed(envelope));
        }
        let state = ctx.state();
        let mut tx = state.db.begin_for(workspace).await?;
        let rows: Vec<(String, String, bool, bool)> = sqlx::query_as(
            "SELECT filename, content_type, inline, content_id IS NOT NULL
               FROM conversations.attachments WHERE message_id = $1 ORDER BY position",
        )
        .bind(message)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Cow::Owned(Envelope {
            attachments: files_only(rows),
            ..envelope.clone()
        }))
    }

    /// The catalogue's rating of every action from `answers` (and the model
    /// that gave them), with the catalogue on.
    fn rate(
        &self,
        envelope: &Envelope,
        answers: &[Option<campbooks_ai::decide::strategy::Decided>],
    ) -> Option<(
        Vec<(campbooks_ai::decide::signals::actions::ActionId, f64)>,
        String,
    )> {
        self.actions.enabled.then(|| {
            let given: Vec<&campbooks_ai::decide::Answer> =
                answers.iter().flatten().map(|d| &d.answer).collect();
            let model = given.first().map(|a| a.model.clone()).unwrap_or_default();
            (likelihoods(envelope, &given), model)
        })
    }

    /// Ask the model about `message` and store its answers: sort the
    /// conversation when its stream answer is accepted and the message is
    /// its first inbound one, then refresh its need.
    #[allow(clippy::too_many_lines)]
    async fn run(
        &self,
        ctx: &mut JobContext,
        workspace: WorkspaceId,
        message: MessageId,
        answered: Answered,
    ) -> Result<Passed, JobError> {
        let Some(model) = &self.model else {
            return Ok(Passed::Done);
        };
        // Not trusted: nothing is read, nothing is asked.
        if !model.trusted() {
            return Ok(Passed::NotTrusted);
        }
        // Mail read from the mailbox's history is never sent to a model.
        if historical(ctx.state(), workspace, message).await? {
            return Ok(Passed::Done);
        }
        let questions = triage_questions();
        // The answers a checked model must have given for the message to
        // count as answered: all but the tolerant ones (the kind of dated
        // thing), which a model may leave out without it being asked again.
        let required: Vec<Question> = questions
            .iter()
            .filter(|q| !is_tolerant(&q.id))
            .cloned()
            .collect();
        // Every triage answer on record (the backlog): with the catalogue
        // on, only whose move it is may still be missing.
        let mut moves_only = false;
        let loaded = match load(ctx, workspace, message, &required, answered).await? {
            Some(loaded) => loaded,
            None if answered == Answered::Every && self.moves.enabled => {
                let moves = [next_move_question()];
                let Some(loaded) = load(ctx, workspace, message, &moves, answered).await? else {
                    return Ok(Passed::Done);
                };
                moves_only = true;
                loaded
            }
            None => return Ok(Passed::Done),
        };
        if loaded.sent_at < Utc::now() - self.backfill {
            return Ok(Passed::Done);
        }

        // Counted against the workspace's daily AI limit (campbooks-cloud#152).
        let usage = Scope::workspace(ctx.state().db.clone(), workspace, PURPOSE);
        let facts = if moves_only {
            Cow::Borrowed(&loaded.envelope)
        } else {
            self.facts(ctx, workspace, message, &loaded.envelope)
                .await?
        };
        let all = if moves_only {
            move_questions(&facts)
        } else {
            self.asked(&questions, &facts)
        };
        let asked = model.strategy.decide(&loaded.envelope, &all);
        let mut answers = match usage.run(asked).await {
            Ok(decisions) => decisions.answers,
            // The model failed (or has not passed) its answers check: the
            // pass does what it does when no model is configured, and
            // stores nothing.
            Err(campbooks_ai::Error::AnswersNotTrusted) => return Ok(Passed::NotTrusted),
            // The workspace reached its daily AI limit: the same, and the
            // message is not asked again later.
            Err(campbooks_ai::Error::OverDailyCap { .. }) => {
                tracing::debug!(workspace = %workspace, "over the daily AI limit: no model pass");
                return Ok(Passed::Done);
            }
            Err(error) => return Err(redact::ai(&error)),
        };
        // The catalogue's answers are rated, never stored as decisions: the
        // triage answers are recorded exactly as without it. The move
        // answers (asked right after them) are recorded with them, and only
        // recorded: the policy has no switch for them, so none acts.
        let (rated, recorded_questions) = if moves_only {
            (None, all.clone())
        } else {
            let moves = self.moves(&facts);
            (
                self.rate(&facts, &answers),
                questions
                    .iter()
                    .chain(&moves)
                    .cloned()
                    .collect::<Vec<Question>>(),
            )
        };
        answers.truncate(recorded_questions.len());
        let recorded = Recorded {
            message,
            conversation: loaded.conversation,
            source: Source::Model,
            strategy: model.strategy.name(),
            questions: &recorded_questions,
            answers: &answers,
            policy: &self.policy,
        };
        let events = ctx.state().events.clone();
        let binding = ctx.state().binding.clone();
        let tracker = ctx.state().tracker.clone();
        let ws = workspace.to_string();
        let tx = ctx.tx().await?;
        // Holding the inbox `FOR SHARE` until this commits, as a batch does:
        // a disconnect removing or freezing it waits for the answers, or the
        // answers see it closed (or the message gone) and keep nothing.
        let open = sqlx::query_scalar!(
            r#"SELECT i.detached_at IS NULL AS "open!" FROM conversations.inboxes i
                WHERE i.id = $1 FOR SHARE"#,
            loaded.inbox as InboxId,
        )
        .fetch_optional(&mut **tx)
        .await?;
        let present = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM conversations.messages WHERE id = $1) AS "e!""#,
            message as MessageId,
        )
        .fetch_one(&mut **tx)
        .await?;
        if open != Some(true) || !present {
            return Ok(Passed::Done);
        }
        // Sorted only by its first inbound message, and never over a
        // member's move or an earlier placement.
        let placed = match recorded.accepted_stream() {
            Some(stream) => {
                sort_first_inbound(
                    tx,
                    loaded.conversation,
                    stream,
                    StreamSource::Model,
                    Inbound::Stored(message),
                )
                .await?
            }
            None => false,
        };
        recorded.store(tx, workspace, placed).await?;
        if let Some((rated, model_name)) = &rated {
            actions::store(tx, (*workspace.as_uuid(), message), rated, model_name).await?;
        }
        if placed {
            let provider_message_ids = provider_message_ids(tx, loaded.conversation).await?;
            Changed {
                workspace: ws.clone(),
                inbox: loaded.inbox,
                conversation: loaded.conversation,
                origin: Origin::Provider,
                changes: vec![Change::Stream],
                provider_message_ids,
            }
            .publish(&events, tx)
            .await?;
            // Placed, whether or not the stream changed (a placement in
            // Primary takes Gmail's Updates tab off too): its received
            // messages go to the stream at the provider as well.
            streams::mirror(&binding, &events, tx, &ws, loaded.conversation, &[]).await?;
        }
        needs::refresh(tx, &events, &ws, loaded.conversation, &self.needs).await?;
        // What the pass stored, counted; never what it read or answered
        // (campbooks-cloud#325). A pass that abstained on everything stored
        // nothing, and tracks nothing.
        let answer_count = answers.iter().flatten().count();
        let conversation = if answer_count > 0 || placed {
            tracked::conversation_now(tx, loaded.conversation).await?
        } else {
            None
        };
        if let Some(conversation) = conversation {
            tracker
                .track(
                    tx,
                    &tracking::MessageDecided {
                        workspace,
                        message_id: *message.as_uuid(),
                        conversation,
                        pass: match answered {
                            Answered::Any => tracking::DecidePass::Arrival,
                            Answered::Every => tracking::DecidePass::Backlog,
                        },
                        answer_count: tracked::count(answer_count),
                        placed,
                        moves_only,
                    },
                )
                .await?;
        }
        Ok(Passed::Done)
    }
}

/// The model pass over every new inbound message, composed with the
/// module's model (none when the `decide` role is not configured), backfill
/// window and policy.
pub struct DecideMessage(Pass);

impl DecideMessage {
    /// A pass asking `model`, for messages sent within `backfill_days`,
    /// marking the answers `policy` accepts and raising needs as `needs`
    /// says.
    pub fn new(
        model: Option<ModelPass>,
        backfill_days: u32,
        policy: Policy,
        needs: NeedSettings,
    ) -> Self {
        Self(Pass {
            model,
            backfill: TimeDelta::days(i64::from(backfill_days)),
            policy,
            needs,
            actions: ActionSettings::default(),
            moves: MoveSettings::default(),
        })
    }

    /// The same pass, asking whose move it is as `moves` says.
    #[must_use]
    pub fn with_moves(mut self, moves: MoveSettings) -> Self {
        self.0.moves = moves;
        self
    }

    /// The same pass, rating the action catalogue as `actions` says.
    #[must_use]
    pub fn with_actions(mut self, actions: ActionSettings) -> Self {
        self.0.actions = actions;
        self
    }
}

impl EventConsumer for DecideMessage {
    type Event = MessageReceived;
    const NAME: &'static str = "conversations.decide_message";
    const QUEUE: &'static str = "ai";
    const MAX_ATTEMPTS: u32 = 5;

    async fn handle(
        &self,
        ctx: &mut JobContext,
        event: Event<MessageReceived>,
    ) -> Result<(), JobError> {
        let facts = event.payload.message;
        if facts.sent_at < Utc::now() - self.0.backfill {
            return Ok(());
        }
        let workspace: WorkspaceId = facts
            .workspace
            .parse()
            .map_err(|_| JobError::fatal("message_received names an invalid workspace"))?;
        // Mail read from the mailbox's history (campbooks-cloud#433) is
        // stored and searchable, nothing more: no model pass, and no
        // structured read that would put its dates on the calendar.
        if historical(ctx.state(), workspace, facts.message).await? {
            return Ok(());
        }
        if self.0.model.is_some() {
            self.0
                .run(ctx, workspace, facts.message, Answered::Any)
                .await?;
        }
        // The sender's own machine-readable dates are read after the pass,
        // whatever it did, so its answer about phishing is on record when it
        // does answer (ADR 0021).
        let tx = ctx.tx().await?;
        crate::features::read_structured::enqueue(tx, &facts.workspace, facts.message).await?;
        Ok(())
    }
}

/// A stored message for the model pass (`conversations.decide_backlog`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backlog {
    /// The message.
    pub message: MessageId,
}

impl Backlog {
    /// Its enqueue options in `workspace`: one pending job per message,
    /// behind live work.
    pub fn options(&self, workspace: WorkspaceId) -> campbooks_kernel::jobs::EnqueueOptions {
        campbooks_kernel::jobs::EnqueueOptions::for_workspace(workspace.to_string())
            .unique(format!("conversations.decide_backlog:{}", self.message))
            .priority(-10)
    }
}

/// The model pass over one stored message that a trusted model never
/// answered.
pub struct DecideBacklog(Pass);

impl DecideBacklog {
    /// The same pass as [`DecideMessage::new`].
    pub fn new(
        model: Option<ModelPass>,
        backfill_days: u32,
        policy: Policy,
        needs: NeedSettings,
    ) -> Self {
        let DecideMessage(pass) = DecideMessage::new(model, backfill_days, policy, needs);
        Self(pass)
    }

    /// The same pass, rating the action catalogue as `actions` says.
    #[must_use]
    pub fn with_actions(mut self, actions: ActionSettings) -> Self {
        self.0.actions = actions;
        self
    }

    /// The same pass, asking whose move it is as `moves` says.
    #[must_use]
    pub fn with_moves(mut self, moves: MoveSettings) -> Self {
        self.0.moves = moves;
        self
    }
}

impl JobHandler for DecideBacklog {
    type Payload = Backlog;
    const NAME: &'static str = "conversations.decide_backlog";
    const QUEUE: &'static str = "ai";
    /// About a day of a provider that does not answer its check, at
    /// [`CHECK_UNAVAILABLE_RETRY`].
    const MAX_ATTEMPTS: u32 = 100;

    async fn run(&self, ctx: &mut JobContext, backlog: Backlog) -> Result<(), JobError> {
        let workspace: WorkspaceId = ctx
            .workspace()
            .and_then(|w| w.parse().ok())
            .ok_or_else(|| JobError::fatal("decide backlog enqueued outside a workspace"))?;
        let passed = self
            .0
            .run(ctx, workspace, backlog.message, Answered::Every)
            .await?;
        // Right after a start the check may not have run yet, or the
        // provider may have been down when it ran: ask again once it has
        // passed, rather than lose the message.
        if matches!(passed, Passed::NotTrusted)
            && let Some(wait) = self.0.model.as_ref().and_then(ModelPass::wait_for_check)
        {
            return Err(JobError::retry_after(
                "the decide answers check has not passed yet",
                wait,
            ));
        }
        Ok(())
    }
}

/// A message's attachments as `(filename, content_type, inline, has a
/// Content-ID)`, without the images its body shows: its files.
fn files_only(rows: Vec<(String, String, bool, bool)>) -> Vec<Attachment> {
    rows.into_iter()
        .filter(|(_, content_type, inline, cid)| {
            !crate::domain::attachments::in_body(*inline, *cid, content_type)
        })
        .map(|(name, content_type, _, _)| Attachment { name, content_type })
        .collect()
}

/// A stored inbound message, read for the model pass.
struct Loaded {
    conversation: ConversationId,
    inbox: InboxId,
    sent_at: DateTime<Utc>,
    envelope: Envelope,
}

/// The message's conversation and envelope, or `None` when there is nothing
/// to do (gone, its inbox detached, outbound, or already answered by a
/// checked model, as `answered` counts it, about `questions`).
async fn load(
    ctx: &JobContext,
    workspace: WorkspaceId,
    message: MessageId,
    questions: &[campbooks_ai::decide::Question],
    answered: Answered,
) -> Result<Option<Loaded>, JobError> {
    let ids: Vec<String> = questions.iter().map(|q| q.id.clone()).collect();
    let state = ctx.state();
    let mut tx = state.db.begin_for(workspace).await?;
    let row = sqlx::query!(
        r#"
        SELECT m.conversation_id AS "conversation: ConversationId",
               m.inbox_id AS "inbox: InboxId", m.direction, m.sent_at,
               m.sender, m.recipients, m.subject, m.headers, m.bodies,
               (SELECT count(DISTINCT d.question) FROM conversations.decisions d
                 WHERE d.message_id = m.id AND d.source = 'model'
                   AND d.model_version LIKE 'checked:%'
                   AND d.question = ANY($2)) AS "answered!",
               i.address AS inbox_address, i.display_name AS inbox_name,
               (SELECT count(*) FROM conversations.inbox_members im
                 WHERE im.inbox_id = i.id) AS "inbox_members!",
               ARRAY(SELECT a.filename FROM conversations.attachments a
                      WHERE a.message_id = m.id ORDER BY a.position) AS "filenames!",
               ARRAY(SELECT a.content_type FROM conversations.attachments a
                      WHERE a.message_id = m.id ORDER BY a.position) AS "content_types!"
          FROM conversations.messages m
          JOIN conversations.inboxes i ON i.id = m.inbox_id
         WHERE m.id = $1
           -- A kept, read-only inbox (its connection removed) is never sent
           -- to a model again.
           AND i.detached_at IS NULL
        "#,
        message as MessageId,
        &ids,
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(row) = row else { return Ok(None) };
    let done = match answered {
        Answered::Any => row.answered > 0,
        Answered::Every => usize::try_from(row.answered).is_ok_and(|n| n >= ids.len()),
    };
    if done || row.direction != "inbound" {
        return Ok(None);
    }
    let decode =
        |e: serde_json::Error| JobError::fatal(format!("stored message: {}", redact::json(&e)));
    let from: Address = serde_json::from_value(row.sender).map_err(decode)?;
    let recipients: Recipients = serde_json::from_value(row.recipients).map_err(decode)?;
    let headers: Headers = serde_json::from_value(row.headers).map_err(decode)?;
    let bodies: Bodies = serde_json::from_value(row.bodies).map_err(decode)?;
    // Its text part, else its HTML read as text (campbooks-cloud#218).
    let body = match words(
        &state.blobs,
        &workspace.to_string(),
        (bodies.text.as_ref(), bodies.html.as_ref()),
        ENVELOPE_BUDGET,
        Quotes::Keep,
    )
    .await
    {
        Ok((body, _)) => cut(body, ENVELOPE_BODY_BYTES),
        // Its blob went with the message (its inbox removed): nothing to do.
        Err(_) if gone(state, workspace, message).await? => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let attachments: Vec<(String, String)> =
        row.filenames.into_iter().zip(row.content_types).collect();
    let mut envelope = envelope(MessageParts {
        from: &from,
        to: &recipients.to,
        cc: &recipients.cc,
        reply_to: &recipients.reply_to,
        subject: &row.subject,
        headers: &headers,
        attachments: &attachments,
        body: &body,
    });
    envelope.recipient = Some(Recipient {
        name: row.inbox_name.unwrap_or_default(),
        addresses: vec![row.inbox_address],
        shared: row.inbox_members > 1,
    });
    Ok(Some(Loaded {
        conversation: row.conversation,
        inbox: row.inbox,
        sent_at: row.sent_at,
        envelope,
    }))
}

/// Whether `message` was read from its mailbox's history (stored
/// `historical`: never analysed, extracted from or raised as a need).
async fn historical(
    state: &campbooks_kernel::AppState,
    workspace: WorkspaceId,
    message: MessageId,
) -> Result<bool, JobError> {
    let mut tx = state.db.begin_for(workspace).await?;
    let historical: Option<bool> =
        sqlx::query_scalar("SELECT historical FROM conversations.messages WHERE id = $1")
            .bind(message)
            .fetch_optional(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(historical == Some(true))
}

/// Whether `message` is gone.
async fn gone(
    state: &campbooks_kernel::AppState,
    workspace: WorkspaceId,
    message: MessageId,
) -> Result<bool, JobError> {
    let mut tx = state.db.begin_for(workspace).await?;
    let present = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM conversations.messages WHERE id = $1) AS "e!""#,
        message as MessageId,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(!present)
}

/// `messages.recipients`.
#[derive(serde::Deserialize)]
struct Recipients {
    #[serde(default)]
    to: Vec<Address>,
    #[serde(default)]
    cc: Vec<Address>,
    #[serde(default)]
    reply_to: Vec<Address>,
}

/// `messages.bodies`.
#[derive(serde::Deserialize)]
struct Bodies {
    #[serde(default)]
    text: Option<BlobRef>,
    #[serde(default)]
    html: Option<BlobRef>,
}

#[cfg(test)]
mod actions_tests;
#[cfg(test)]
mod usage_tests;

#[cfg(test)]
mod tests {
    use campbooks_ai::{
        AiConfig, Gateway, Protocol, ProviderConfig, Role,
        decide::{
            check::{CheckOutcome, CheckReport},
            signals::email::triage,
        },
    };
    use campbooks_kernel::{db::BeginFor as _, tenancy::WorkspaceId};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    use crate::{
        ConversationsConfig, ConversationsDeps, Policy, Switch,
        domain::decide::Source,
        testkit::{Gated, Kit, Scripted, sorting_deps},
    };

    /// A laya-serve answering every question the same way: the newsletter
    /// is "primary", confidently (zero-shot answers can be wrong).
    fn laya_answers() -> Value {
        let noul = |p: f64| json!({"type": "noul", "noul": p, "confidence": p});
        json!({
            "model": "laya-test",
            "answers": {
                "stream": {"type": "choice", "choice": "primary",
                    "probabilities": {"primary": 0.97, "updates": 0.01, "receipts": 0.01,
                                      "newsletters": 0.01}},
                "needs_reply": noul(0.9),
                "asks_action": noul(0.8),
                "has_deadline": noul(0.7),
                "urgency": {"type": "score", "score": 1.0,
                    "probabilities": {"0": 0.2, "1": 0.6, "2": 0.2}},
                "suspicious": noul(0.05),
                "money": {"type": "choice", "choice": "neither",
                    "probabilities": {"owed": 0.02, "paid": 0.02, "neither": 0.96}},
                "has_dated_thing": noul(0.1)
            }
        })
    }

    /// A finished answers check with `outcome`.
    fn check(outcome: CheckOutcome) -> CheckReport {
        CheckReport {
            outcome,
            right: if outcome == CheckOutcome::Passed {
                33
            } else {
                8
            },
            total: 33,
            model: Some("laya-test".into()),
            checked_at: chrono::Utc::now(),
        }
    }

    /// The test kit's settings with no model of its own: the pass asks the
    /// `decide` role, if any.
    fn without_model() -> ConversationsDeps {
        ConversationsDeps {
            model: None,
            ..sorting_deps()
        }
    }

    async fn kit_with_model(db: PgPool, server: &MockServer, backfill_days: u32) -> Kit {
        kit_with_checked_model(db, server, backfill_days, CheckOutcome::Passed).await
    }

    /// A Laya gateway on `server` whose answers check ended in `outcome`.
    fn checked_gateway(server: &MockServer, outcome: CheckOutcome) -> Gateway {
        let provider = ProviderConfig::new(
            format!("{}/v1", server.uri()).parse().unwrap(),
            "convaiinnovations/laya-multilingual",
        )
        .with_protocol(Protocol::Laya);
        let gateway = Gateway::new(AiConfig {
            roles: [(Role::Decide, provider)].into(),
            ..AiConfig::default()
        })
        .unwrap();
        gateway.record_answers_check(check(outcome));
        gateway
    }

    #[tokio::test]
    async fn a_provider_down_at_its_check_is_waited_for_and_a_failed_one_refused() {
        let server = MockServer::start().await;
        let pass = |outcome| {
            super::ModelPass::new(
                std::sync::Arc::new(Scripted::fixtures()),
                Some(checked_gateway(&server, outcome)),
            )
        };
        let down = pass(CheckOutcome::Unavailable);
        assert!(!down.trusted() && !down.refused());
        assert_eq!(down.wait_for_check(), Some(super::CHECK_UNAVAILABLE_RETRY));
        let failed = pass(CheckOutcome::Failed);
        assert!(failed.refused());
        assert_eq!(
            failed.wait_for_check(),
            None,
            "a failed check is not waited for"
        );
        let passed = pass(CheckOutcome::Passed);
        assert!(passed.trusted() && !passed.refused());
    }

    async fn kit_with_checked_model(
        db: PgPool,
        server: &MockServer,
        backfill_days: u32,
        outcome: CheckOutcome,
    ) -> Kit {
        let deps = ConversationsDeps {
            ai: Some(checked_gateway(server, outcome)),
            config: ConversationsConfig {
                decide_backfill_days: backfill_days,
                ..without_model().config
            },
            ..without_model()
        };
        Kit::with_deps(db, deps).await
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn model_answers_act_where_the_policy_accepts_them(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(laya_answers()))
            .expect(3)
            .mount(&server)
            .await;
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;

        // One call per inbound message, none for the outbound one.
        let rows: Vec<(String, String, Value, bool, i16, Option<String>)> = sqlx::query_as(
            "SELECT m.provider_message_id, d.question, d.value, d.acted, d.state_version,
                    d.model_version
               FROM conversations.decisions d
               JOIN conversations.messages m ON m.id = d.message_id
              WHERE d.source = 'model' ORDER BY 1, 2",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        // Seven triage answers and the dated-thing one; this model leaves
        // the kind of dated thing out, which records nothing.
        assert_eq!(rows.len(), 3 * 8);
        // Recorded with the envelope version (context 3, copied-only) and the
        // stamp of the passed answers check.
        assert!(rows.iter().all(
            |(.., version, model_version)| *version == crate::STATE_VERSION
                && *version == 4
                && model_version.as_deref() == Some("checked:ctx3")
        ));
        // Acted where the policy (0.9 for every model answer here) accepts
        // it: the stream (0.97), the reply (0.9) and "not suspicious"
        // (0.95); the rest are suggestions.
        let acted: Vec<&str> = rows
            .iter()
            .filter(|(m, _, _, acted, ..)| m == "en-1" && *acted)
            .map(|(_, q, ..)| q.as_str())
            .collect();
        assert_eq!(acted, ["needs_reply", "stream", "suspicious"]);
        // The model's confident "primary" placed the newsletter: zero-shot
        // answers can be wrong, which is why its operating points come from
        // the eval.
        assert_eq!(
            kit.stream_of("en-3").await,
            ("primary".to_owned(), "model".to_owned())
        );
        let (probabilities, model): (Value, String) = sqlx::query_as(
            "SELECT d.probabilities, d.model FROM conversations.decisions d
              WHERE d.source = 'model' AND d.question = 'urgency' LIMIT 1",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(probabilities.as_array().unwrap().len(), 3);
        assert_eq!(model, "laya-test");

        // A replayed delivery asks nothing again.
        let replayed = kit
            .state
            .events
            .replay(
                &kit.state.db,
                "conversations.decide_message",
                campbooks_kernel::events::ReplayFrom::Beginning,
            )
            .await
            .unwrap();
        assert_eq!(replayed, 3);
        kit.run_jobs().await;
    }

    /// The model reading a hotel's booking: it names a dated thing and its
    /// kind with the rest.
    fn booking_answers() -> Value {
        let mut answers = laya_answers();
        let kinds = [
            "deadline",
            "charge",
            "appointment",
            "meeting",
            "travel",
            "stay",
            "show",
            "reservation",
            "delivery",
            "expiry",
            "none",
        ];
        let probabilities: serde_json::Map<String, Value> = kinds
            .iter()
            .map(|kind| {
                (
                    (*kind).to_owned(),
                    json!(if *kind == "stay" { 0.5 } else { 0.05 }),
                )
            })
            .collect();
        answers["answers"]["has_dated_thing"] =
            json!({"type": "noul", "noul": 0.93, "confidence": 0.93});
        answers["answers"]["dated_kind"] =
            json!({"type": "choice", "choice": "stay", "probabilities": probabilities});
        answers
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_booking_is_recorded_with_its_kind_from_the_same_call(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(booking_answers()))
            .expect(3)
            .mount(&server)
            .await;
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;

        let rows: Vec<(String, String, Value, bool)> = sqlx::query_as(
            "SELECT m.provider_message_id, d.question, d.value, d.acted
               FROM conversations.decisions d
               JOIN conversations.messages m ON m.id = d.message_id
              WHERE d.source = 'model' AND d.question IN ('has_dated_thing', 'dated_kind')
              ORDER BY 1, 2",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        // Both answers of each of the three messages, from the one call each
        // (the mock expects three), and only suggestions: the committed
        // report measures neither question.
        assert_eq!(rows.len(), 3 * 2);
        for (_, question, value, acted) in &rows {
            assert!(!acted, "{question} only records");
            match question.as_str() {
                "has_dated_thing" => assert_eq!(value, &json!(true)),
                _ => assert_eq!(value, &json!("stay")),
            }
        }
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_kind_the_model_leaves_out_or_invents_fails_nothing(db: PgPool) {
        let server = MockServer::start().await;
        let mut answers = laya_answers();
        answers["answers"]["has_dated_thing"] = json!({"type": "noul", "noul": 0.9});
        // Outside the options: nothing to record for it, and no failure.
        answers["answers"]["dated_kind"] = json!({
            "type": "choice", "choice": "party", "probabilities": {"party": 1.0}
        });
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answers))
            .expect(3)
            .mount(&server)
            .await;
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;
        let kinds: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions WHERE question = 'dated_kind'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(kinds, 0);
        let dated: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions
              WHERE question = 'has_dated_thing' AND source = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(dated, 3);
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn the_model_sorting_a_conversation_is_announced(db: PgPool) {
        let kit = Kit::new(db.clone()).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;
        let newsletter = kit.conversation_of("en-3").await;
        let changed = kit.events("conversations.conversation_changed").await;
        let sorted: Vec<&Value> = changed
            .iter()
            .filter(|e| e["conversation"] == newsletter.as_str())
            .collect();
        assert_eq!(sorted.len(), 1, "{changed:?}");
        assert_eq!(sorted[0]["changes"], json!(["stream"]));
        assert_eq!(sorted[0]["state"]["stream"], "newsletters");
        // Primary is placed too, with nothing to announce: it did not move.
        assert_eq!(
            kit.stream_of("en-1").await,
            ("primary".to_owned(), "model".to_owned())
        );
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn the_model_replaces_a_placement_by_the_retired_rules(db: PgPool) {
        let model = Gated::closed(Scripted::fixtures());
        let kit = Kit::with_deps(db.clone(), sorting_deps().with_model(model.clone())).await;
        let workspace = WorkspaceId::new();
        let (_, sam) = kit.member("sam", workspace);
        let inbox = kit
            .inbox(
                workspace,
                "sam@example.com",
                &[(sam, crate::model::InboxRole::Manager)],
            )
            .await;
        kit.ingest(workspace, inbox, "en").await;
        // The content rules placed the newsletter before the upgrade.
        sqlx::query(
            "UPDATE conversations.conversations c
                SET stream = 'receipts', stream_source = 'rules'
               FROM conversations.messages m
              WHERE m.conversation_id = c.id AND m.provider_message_id = 'en-3'",
        )
        .execute(&db)
        .await
        .unwrap();

        model.open();
        kit.state
            .events
            .replay(
                &kit.state.db,
                "conversations.decide_message",
                campbooks_kernel::events::ReplayFrom::Beginning,
            )
            .await
            .unwrap();
        kit.run_jobs().await;
        assert_eq!(
            kit.stream_of("en-3").await,
            ("newsletters".to_owned(), "model".to_owned())
        );
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_members_move_sticks(db: PgPool) {
        // The mail is stored while the model is not trusted yet (so in
        // Primary), and a member moves the newsletter to Updates before the
        // model answers.
        let model = Gated::closed(Scripted::fixtures());
        let kit = Kit::with_deps(db.clone(), sorting_deps().with_model(model.clone())).await;
        let workspace = WorkspaceId::new();
        let (token, sam) = kit.member("sam", workspace);
        let inbox = kit
            .inbox(
                workspace,
                "sam@example.com",
                &[(sam, crate::model::InboxRole::Manager)],
            )
            .await;
        kit.ingest(workspace, inbox, "en").await;
        let id = kit.conversation_of("en-3").await;
        let moved = kit
            .post(
                &token,
                &format!("/api/v1/w/{workspace}/conversations/{id}/stream"),
                Some(json!({"stream": "updates"})),
            )
            .await;
        assert_eq!(moved.status, axum::http::StatusCode::OK, "{:?}", moved.json);

        // Then the model answers "newsletters", confidently.
        model.open();
        kit.state
            .events
            .replay(
                &kit.state.db,
                "conversations.decide_message",
                campbooks_kernel::events::ReplayFrom::Beginning,
            )
            .await
            .unwrap();
        kit.run_jobs().await;
        assert_eq!(
            kit.stream_of("en-3").await,
            ("updates".to_owned(), "member".to_owned())
        );
        let (value, acted): (Value, bool) = sqlx::query_as(
            "SELECT d.value, d.acted FROM conversations.decisions d
               JOIN conversations.messages m ON m.id = d.message_id
              WHERE m.provider_message_id = 'en-3' AND d.question = 'stream'
                AND d.source = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!((value, acted), (json!("newsletters"), false));
        // The others it sorted.
        assert_eq!(
            kit.stream_of("en-4").await,
            ("updates".to_owned(), "model".to_owned())
        );
    }

    /// The model reading a code host's security alert: in Updates, asking
    /// for an action, no reply.
    fn alert_answers() -> Value {
        let noul = |p: f64| json!({"type": "noul", "noul": p});
        json!({
            "model": "laya-test",
            "answers": {
                "stream": {"type": "choice", "choice": "updates",
                    "probabilities": {"primary": 0.01, "updates": 0.97, "receipts": 0.01,
                                      "newsletters": 0.01}},
                "needs_reply": noul(0.05),
                "asks_action": noul(0.95),
                "has_deadline": noul(0.1),
                "urgency": {"type": "score", "score": 1.0,
                    "probabilities": {"0": 0.2, "1": 0.6, "2": 0.2}},
                "suspicious": noul(0.02),
                "money": {"type": "choice", "choice": "neither",
                    "probabilities": {"owed": 0.02, "paid": 0.02, "neither": 0.96}},
                "has_dated_thing": noul(0.1)
            }
        })
    }

    /// The model reading a comment on a watched issue as needing a reply,
    /// confidently: it reads its question mark as one for the recipient.
    fn comment_answers() -> Value {
        let noul = |p: f64| json!({"type": "noul", "noul": p});
        json!({
            "model": "laya-test",
            "answers": {
                "stream": {"type": "choice", "choice": "updates",
                    "probabilities": {"primary": 0.2, "updates": 0.7, "receipts": 0.05,
                                      "newsletters": 0.05}},
                "needs_reply": noul(0.95),
                "asks_action": noul(0.1),
                "has_deadline": noul(0.05),
                "urgency": {"type": "score", "score": 0.2,
                    "probabilities": {"0": 0.8, "1": 0.2, "2": 0.0}},
                "suspicious": noul(0.02),
                "money": {"type": "choice", "choice": "neither",
                    "probabilities": {"owed": 0.02, "paid": 0.02, "neither": 0.96}},
                "has_dated_thing": noul(0.1)
            }
        })
    }

    /// Sam's inbox holding the recorded batch `recorded`, read by the facts
    /// and by a model answering `answers`; and the state the model read.
    async fn read_recorded(
        db: &PgPool,
        recorded: &Value,
        answers: Value,
    ) -> (Kit, WorkspaceId, String) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answers))
            .expect(1)
            .mount(&server)
            .await;
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        let batch = crate::dev::record(&kit.state, workspace, inbox, recorded)
            .await
            .unwrap();
        crate::dev::submit(&kit.state, workspace, &batch)
            .await
            .unwrap();
        kit.run_jobs().await;
        let model: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions WHERE source = 'model'",
        )
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(model, 8, "the model pass ran");
        let request = &server.received_requests().await.unwrap()[0];
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let state = body["state"].as_str().unwrap().to_owned();
        (kit, workspace, state)
    }

    fn fixture(name: &str) -> Value {
        serde_json::from_str(&crate::testkit::fixture(name)).unwrap()
    }

    async fn needs(db: &PgPool) -> Vec<(String, String, String, String)> {
        sqlx::query_as(
            "SELECT reason, trust, basis, state FROM conversations.needs ORDER BY updated_at",
        )
        .fetch_all(db)
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_notification_the_model_reads_as_a_to_do_is_no_need_without_a_deadline(db: PgPool) {
        let (kit, _, state) = read_recorded(&db, &fixture("dependabot"), alert_answers()).await;
        assert_eq!(
            kit.stream_of("dependabot-1").await,
            ("updates".to_owned(), "model".to_owned())
        );
        assert!(
            needs(&db).await.is_empty(),
            "automated mail asks something only with a time limit"
        );
        // The model was told the facts, as hints.
        assert!(
            state.contains(
                "Facts from the headers, not decisions: list mail (List-Id \
                 \"example-org/demo-shop <demo-shop.example-org.github.com>\"); \
                 service sender address."
            ),
            "{state}"
        );
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_notification_asking_by_a_deadline_is_a_sure_do_in_updates(db: PgPool) {
        let mut answers = alert_answers();
        answers["answers"]["has_deadline"] = json!({"type": "noul", "noul": 0.9});
        read_recorded(&db, &fixture("dependabot"), answers).await;
        assert_eq!(
            needs(&db).await,
            [(
                "do".to_owned(),
                "sure".to_owned(),
                "model".to_owned(),
                "open".to_owned()
            )]
        );
        let due: Option<chrono::NaiveDate> =
            sqlx::query_scalar("SELECT due_on FROM conversations.needs")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(due, None, "no due date until one is extracted");
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn the_model_is_told_when_the_senders_domain_failed_authentication(db: PgPool) {
        let mut recorded = fixture("dependabot");
        recorded["changes"][0]["message"]["headers"]["authentication_results"] = json!(
            "mx.google.com; dkim=fail header.i=@github.com; dmarc=fail header.from=github.com"
        );
        let (_, _, state) = read_recorded(&db, &recorded, alert_answers()).await;
        assert!(
            state.contains("the sender's domain failed authentication"),
            "{state}"
        );
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn the_facts_no_wins_over_the_models_yes_on_a_notification(db: PgPool) {
        let (..) = read_recorded(&db, &fixture("github-comment"), comment_answers()).await;
        assert_eq!(needs(&db).await, []);
        let answers: Vec<(String, Value, bool)> = sqlx::query_as(
            "SELECT source, value, acted FROM conversations.decisions
              WHERE question = 'needs_reply' ORDER BY source",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(
            answers,
            [
                ("model".to_owned(), json!(true), true),
                ("rules".to_owned(), json!(false), true),
            ]
        );
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_question_its_answers_no_longer_support_is_withdrawn(db: PgPool) {
        let (kit, workspace, _) =
            read_recorded(&db, &fixture("github-comment"), comment_answers()).await;
        let conversation = kit.conversation_of("github-comment-1").await;
        let message = kit.message_of("github-comment-1").await;
        // What an earlier `raise` stored: a question the answers on record
        // no longer support.
        sqlx::query(
            "INSERT INTO conversations.needs
                 (conversation_id, workspace_id, message_id, reason, trust, basis, question,
                  state, latest_inbound_id)
             VALUES ($1::uuid, $2, $3::uuid, 'review', 'check', 'model', 'asks_action', 'open',
                     $3::uuid)",
        )
        .bind(&conversation)
        .bind(workspace.as_uuid())
        .bind(&message)
        .execute(&db)
        .await
        .unwrap();

        let refresh = |kit: &Kit| {
            let state = kit.state.clone();
            let conversation = conversation.clone();
            async move {
                let mut tx = state.db.begin_for(workspace).await.unwrap();
                crate::domain::needs::refresh(
                    &mut tx,
                    &state.events,
                    &workspace.to_string(),
                    conversation.parse().unwrap(),
                    &crate::domain::needs::NeedSettings::new(
                        36_500,
                        &crate::domain::policy::Policy::baseline(),
                    ),
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        };
        refresh(&kit).await;
        let (state, cause): (String, Option<String>) =
            sqlx::query_as("SELECT state, cleared_because FROM conversations.needs")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(
            (state.as_str(), cause.as_deref()),
            ("cleared", Some("superseded"))
        );
        let events = kit.events("conversations.need_changed").await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["need"], Value::Null);
        assert_eq!(events[0]["cleared_because"], "superseded");

        // Again: nothing more to say.
        refresh(&kit).await;
        assert_eq!(kit.events("conversations.need_changed").await.len(), 1);
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn mail_older_than_the_backfill_window_gets_no_model_pass(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(laya_answers()))
            .expect(0)
            .mount(&server)
            .await;
        // The fixtures were sent in early October 2026.
        let kit = kit_with_model(db.clone(), &server, 1).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;
        let model: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions WHERE source = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(model, 0);
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_provider_failure_retries_without_echoing_the_body(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_string("Subject: Q4 plan"))
            .mount(&server)
            .await;
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        let batch = kit.batch(workspace, inbox, "en").await;
        crate::dev::submit(&kit.state, workspace, &batch)
            .await
            .unwrap();
        campbooks_kernel::jobs::Worker::new(kit.state.clone())
            .run_until_idle()
            .await;
        let errors: Vec<String> = sqlx::query_scalar(
            "SELECT last_error FROM kernel.jobs
              WHERE kind = 'conversations.decide_message' AND last_error IS NOT NULL",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert!(!errors.is_empty());
        assert!(
            errors.iter().all(|e| e == "decide provider answered 400"),
            "{errors:?}"
        );
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn an_off_network_decide_role_without_opt_in_leaves_only_the_facts(db: PgPool) {
        // `decide.example.com` is off the instance's network: no mail goes
        // there (nothing could answer anyway), only the facts read mail.
        let provider = ProviderConfig::new(
            "https://decide.example.com/v1".parse().unwrap(),
            "convaiinnovations/laya-multilingual",
        )
        .with_protocol(Protocol::Laya);
        let gateway = Gateway::new(AiConfig {
            roles: [(Role::Decide, provider)].into(),
            ..AiConfig::default()
        })
        .unwrap();
        let deps = ConversationsDeps {
            ai: Some(gateway),
            ..without_model()
        };
        let kit = Kit::with_deps(db.clone(), deps).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;

        let by_source: Vec<(String, i64)> = sqlx::query_as(
            "SELECT source, count(*) FROM conversations.decisions GROUP BY 1 ORDER BY 1",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(by_source, [("rules".to_owned(), 2)], "the facts answered");
        let failed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM kernel.jobs WHERE state = 'failed' OR last_error IS NOT NULL",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(failed, 0);
    }

    /// What a workspace's sorting came to, by fixture message: every
    /// decision, the conversation's stream and its need.
    async fn sorting(db: &PgPool, workspace: WorkspaceId) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws(' | ', m.provider_message_id, c.stream, c.stream_source,
                    (SELECT string_agg(concat_ws(':', d.question, d.source, d.value::text, d.acted),
                                       ',' ORDER BY d.question, d.source)
                       FROM conversations.decisions d WHERE d.message_id = m.id),
                    (SELECT concat_ws(':', n.reason, n.trust, n.basis, n.state)
                       FROM conversations.needs n WHERE n.conversation_id = c.id))
               FROM conversations.messages m
               JOIN conversations.conversations c ON c.id = m.conversation_id
              WHERE m.workspace_id::text = $1 ORDER BY m.provider_message_id",
        )
        .bind(workspace.to_string())
        .fetch_all(db)
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_model_that_failed_its_answers_check_is_as_if_absent(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(laya_answers()))
            .expect(0)
            .mount(&server)
            .await;
        let failing =
            kit_with_checked_model(db.clone(), &server, 100_000, CheckOutcome::Failed).await;
        let with_failing = WorkspaceId::new();
        let inbox = failing.inbox(with_failing, "sam@example.com", &[]).await;
        failing.ingest(with_failing, inbox, "en").await;

        let none = Kit::with_deps(db.clone(), without_model()).await;
        let without = WorkspaceId::new();
        let inbox = none.inbox(without, "sam@example.com", &[]).await;
        none.ingest(without, inbox, "en").await;

        let failing_sorted = sorting(&db, with_failing).await;
        assert!(!failing_sorted.is_empty());
        assert_eq!(failing_sorted, sorting(&db, without).await);
        let failed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM kernel.jobs WHERE state = 'failed' OR last_error IS NOT NULL",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(failed, 0, "skipped, not failed");
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn model_answers_no_check_vouched_for_are_kept_but_not_read(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(laya_answers()))
            .mount(&server)
            .await;
        // A policy that only records the model's reply and action answers
        // leaves its "yes" to be put as a question.
        let deps = ConversationsDeps {
            ai: Some(checked_gateway(&server, CheckOutcome::Passed)),
            config: ConversationsConfig {
                decide_backfill_days: 100_000,
                ..without_model().config
            },
            ..without_model()
        };
        let policy: Policy = deps
            .policy
            .clone()
            .with(triage::NEEDS_REPLY, Source::Model, Switch::Record)
            .with(triage::ASKS_ACTION, Source::Model, Switch::Record);
        let kit = Kit::with_deps(db.clone(), deps.with_policy(policy.clone())).await;
        let workspace = WorkspaceId::new();
        let (token, sam) = kit.member("sam", workspace);
        let inbox = kit
            .inbox(
                workspace,
                "sam@example.com",
                &[(sam, crate::model::InboxRole::Manager)],
            )
            .await;
        kit.ingest(workspace, inbox, "en").await;

        // The model read whose inbox it was.
        let requests = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert!(
            body["state"]
                .as_str()
                .unwrap()
                .contains("The recipient is sam@example.com, who reads this personal inbox."),
            "{body}"
        );

        let id = kit.conversation_of("en-1").await;
        let uri = format!("/api/v1/w/{workspace}/conversations/{id}");
        let sources = |json: &Value| -> Vec<String> {
            json["decisions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["source"].as_str().unwrap().to_owned())
                .collect()
        };
        let checked = kit.get(&token, &uri).await;
        assert!(
            sources(&checked.json).iter().any(|s| s == "model"),
            "{:?}",
            checked.json
        );
        let questions_before: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.needs WHERE basis = 'model' AND state = 'open'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert!(questions_before > 0, "the model's yes put questions");

        // What the migration does to answers from before the check.
        sqlx::query(
            "UPDATE conversations.decisions SET model_version = 'laya-0.3.21-unchecked'
              WHERE source = 'model'",
        )
        .execute(&db)
        .await
        .unwrap();
        let unchecked = kit.get(&token, &uri).await;
        assert!(
            sources(&unchecked.json).iter().all(|s| s == "rules"),
            "{:?}",
            unchecked.json
        );
        let kept: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions WHERE source = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert!(kept > 0, "kept, not deleted");

        // Read again on the next refresh, the open questions they raised are
        // withdrawn (superseded), and none is raised again.
        let conversations: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT conversation_id::text FROM conversations.needs
              WHERE basis = 'model' AND state = 'open'",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        let settings = crate::domain::needs::NeedSettings::new(36_500, &policy);
        let refresh_all = || async {
            for conversation in &conversations {
                let mut tx = kit.state.db.begin_for(workspace).await.unwrap();
                crate::domain::needs::refresh(
                    &mut tx,
                    &kit.state.events,
                    &workspace.to_string(),
                    conversation.parse().unwrap(),
                    &settings,
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        };
        refresh_all().await;
        let (open, superseded): (i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE state = 'open'),
                    count(*) FILTER (WHERE cleared_because = 'superseded')
               FROM conversations.needs WHERE basis = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(open, 0);
        assert_eq!(superseded, questions_before);

        sqlx::query("DELETE FROM conversations.needs")
            .execute(&db)
            .await
            .unwrap();
        refresh_all().await;
        let raised_again: i64 =
            sqlx::query_scalar("SELECT count(*) FROM conversations.needs WHERE basis = 'model'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(raised_again, 0);

        // Asked again, a trusted model's answers replace the unchecked ones.
        kit.state
            .events
            .replay(
                &kit.state.db,
                "conversations.decide_message",
                campbooks_kernel::events::ReplayFrom::Beginning,
            )
            .await
            .unwrap();
        kit.run_jobs().await;
        let versions: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT DISTINCT model_version FROM conversations.decisions WHERE source = 'model'",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(versions, [Some("checked:ctx3".to_owned())]);
    }

    /// The recorded batch `name`, read by the inbox's history import.
    async fn ingest_history(
        kit: &Kit,
        workspace: WorkspaceId,
        inbox: crate::model::InboxId,
        name: &str,
    ) {
        let mut recorded: Value = serde_json::from_str(&crate::testkit::fixture(name)).unwrap();
        recorded["history"] = json!(true);
        let batch = crate::dev::record(&kit.state, workspace, inbox, &recorded)
            .await
            .unwrap();
        crate::dev::submit(&kit.state, workspace, &batch)
            .await
            .unwrap();
        kit.run_jobs().await;
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn history_mail_is_stored_and_never_sent_to_a_model_or_raised(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(laya_answers()))
            .expect(0)
            .mount(&server)
            .await;
        // A window that would take the fixtures (sent in October 2026): the
        // only thing keeping the model out is that the mail is history.
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        ingest_history(&kit, workspace, inbox, "en").await;

        let (stored, historical): (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE historical) FROM conversations.messages",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert!(stored > 0, "the history is stored");
        assert_eq!(
            historical, stored,
            "every message of the import is historical"
        );
        let model: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions WHERE source = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(model, 0, "no model pass");
        let (needs, reads): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM conversations.needs),
                    (SELECT count(*) FROM conversations.message_reads)",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!((needs, reads), (0, 0), "no need, no read");
        assert!(
            kit.events("conversations.need_changed").await.is_empty(),
            "nothing for attention or Home"
        );
        assert!(
            kit.events("conversations.member_replied").await.is_empty(),
            "no \"Done?\" asked of the history"
        );
        // Still announced for search, and never mirrored to the provider.
        assert!(
            !kit.events("conversations.message_received")
                .await
                .is_empty()
        );
        let mirrored: i64 =
            sqlx::query_scalar("SELECT count(*) FROM conversations.messages WHERE mirrors_stream")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(mirrored, 0);
        // A replay of the decide consumer (as a deploy would) asks nothing.
        kit.state
            .events
            .replay(
                &kit.state.db,
                "conversations.decide_message",
                campbooks_kernel::events::ReplayFrom::Beginning,
            )
            .await
            .unwrap();
        kit.run_jobs().await;
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn the_same_mail_arriving_live_is_sent_to_the_model(db: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(laya_answers()))
            .expect(1..)
            .mount(&server)
            .await;
        let kit = kit_with_model(db.clone(), &server, 100_000).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        kit.ingest(workspace, inbox, "en").await;
        let model: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations.decisions WHERE source = 'model'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert!(model > 0, "the control: live mail is asked");
    }

    #[sqlx::test(migrations = "../../../migrations")]
    async fn a_need_is_never_raised_on_a_historical_message_even_when_recent(db: PgPool) {
        let kit = Kit::new(db.clone()).await;
        let workspace = WorkspaceId::new();
        let inbox = kit.inbox(workspace, "sam@example.com", &[]).await;
        ingest_history(&kit, workspace, inbox, "en").await;
        // Refreshing by hand (a wake, a backfill) with a window that takes
        // the mail changes nothing.
        let conversations: Vec<String> =
            sqlx::query_scalar("SELECT id::text FROM conversations.conversations")
                .fetch_all(&db)
                .await
                .unwrap();
        for conversation in conversations {
            let mut tx = kit.state.db.begin_for(workspace).await.unwrap();
            crate::domain::needs::refresh(
                &mut tx,
                &kit.state.events,
                &workspace.to_string(),
                conversation.parse().unwrap(),
                &crate::domain::needs::NeedSettings::new(
                    36_500,
                    &crate::domain::policy::Policy::baseline(),
                ),
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let needs: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations.needs")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(needs, 0);
    }
}
