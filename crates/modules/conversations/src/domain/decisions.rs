//! Storing the decide pass's answers.

use campbooks_ai::decide::{
    AnswerValue, Question, QuestionKind,
    signals::{email::triage, moves},
    strategy::Decided,
};
use campbooks_kernel::tenancy::WorkspaceId;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{
    decide::{STATE_VERSION, Source},
    policy::Policy,
};
use crate::model::{ConversationId, DecisionId, MessageId, Stream};

/// One strategy's verdicts on one message, with the switch applied.
#[derive(Debug)]
pub struct Recorded<'a> {
    /// The message.
    pub message: MessageId,
    /// Its conversation.
    pub conversation: ConversationId,
    /// What kind of strategy answered.
    pub source: Source,
    /// The strategy's name.
    pub strategy: &'a str,
    /// The questions asked.
    pub questions: &'a [Question],
    /// One answer (or abstention) per question, with its reasons.
    pub answers: &'a [Option<Decided>],
    /// Which answers may act.
    pub policy: &'a Policy,
}

impl Recorded<'_> {
    /// The answer to `question` that the policy lets act, if any.
    pub fn accepted(&self, question: &str) -> Option<&Decided> {
        let switch = self.policy.switch(question, self.source);
        self.questions
            .iter()
            .zip(self.answers)
            .find(|(q, _)| q.id == question)
            .and_then(|(_, verdict)| verdict.as_ref())
            .filter(|decided| switch.accepts(&decided.answer))
    }

    /// The stream the policy lets the stream answer place the conversation
    /// in, if any.
    pub fn accepted_stream(&self) -> Option<Stream> {
        match &self.accepted(triage::STREAM)?.answer.value {
            AnswerValue::Choice(label) => label.parse().ok(),
            _ => None,
        }
    }

    /// Store every non-abstaining verdict. An answer is marked `acted` when
    /// the policy accepts it; the stream answer only when it actually placed
    /// the conversation (`placed_stream`; later messages never re-sort). A
    /// verdict already stored for the same message, question and source (a
    /// replayed delivery) is kept, unless it is a model answer no answers
    /// check vouched for (`model_version` without the `checked:` stamp): a
    /// trusted model asked again replaces it.
    pub async fn store(
        &self,
        conn: &mut PgConnection,
        workspace: WorkspaceId,
        placed_stream: bool,
    ) -> Result<(), sqlx::Error> {
        for (question, decided) in self.questions.iter().zip(self.answers) {
            let Some(decided) = decided else { continue };
            let acted = if question.id == triage::STREAM {
                placed_stream
            } else {
                self.accepted(&question.id).is_some()
            };
            let answer = &decided.answer;
            let reasons: Vec<_> = decided
                .reasons
                .iter()
                .map(|r| json!({"rule": r.rule, "evidence": r.evidence}))
                .collect();
            let latency_ms = i32::try_from(answer.latency.as_millis()).unwrap_or(i32::MAX);
            sqlx::query!(
                r#"
                INSERT INTO conversations.decisions
                    (id, workspace_id, message_id, conversation_id, question, source, strategy,
                     value, options, probabilities, confidence, model, model_version,
                     latency_ms, reasons, acted, state_version)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
                ON CONFLICT (message_id, question, source) DO UPDATE
                   SET strategy = EXCLUDED.strategy, value = EXCLUDED.value,
                       options = EXCLUDED.options, probabilities = EXCLUDED.probabilities,
                       confidence = EXCLUDED.confidence, model = EXCLUDED.model,
                       model_version = EXCLUDED.model_version,
                       latency_ms = EXCLUDED.latency_ms, reasons = EXCLUDED.reasons,
                       acted = EXCLUDED.acted, state_version = EXCLUDED.state_version,
                       created_at = now()
                 WHERE conversations.decisions.source = 'model'
                   AND coalesce(conversations.decisions.model_version, '') NOT LIKE 'checked:%'
                   AND EXCLUDED.model_version LIKE 'checked:%'
                "#,
                DecisionId::new() as DecisionId,
                workspace.as_uuid(),
                self.message as MessageId,
                self.conversation as ConversationId,
                question.id,
                self.source.as_str(),
                self.strategy,
                value_json(&answer.value),
                options_json(question),
                answer.probabilities.as_ref().map(|p| json!(p)),
                answer.confidence,
                answer.model,
                answer.model_version,
                latency_ms,
                json!(reasons),
                acted,
                STATE_VERSION,
            )
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    }
}

fn value_json(value: &AnswerValue) -> Value {
    match value {
        AnswerValue::Choice(label) => json!(label),
        AnswerValue::Score(level) => json!(level),
        AnswerValue::Noul(holds) => json!(holds),
    }
}

/// The options in the order the probabilities are given. The `awaited`
/// question's options keep their descriptions too (`{label, description}`):
/// each names the person it stood for when it was asked, so a stored `p2`
/// is only ever read as that person (campbooks-cloud#293).
fn options_json(question: &Question) -> Value {
    match &question.kind {
        QuestionKind::Choice { options, .. } if question.id == moves::question::AWAITED => json!(
            options
                .iter()
                .map(|o| json!({"label": o.label, "description": o.description}))
                .collect::<Vec<_>>()
        ),
        QuestionKind::Choice { options, .. } => {
            json!(options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>())
        }
        QuestionKind::Score { levels, .. } => json!(levels),
        QuestionKind::Noul { .. } => json!(["false", "true"]),
    }
}

/// The source Scout's read stores its phishing verdict under
/// (campbooks-cloud#440).
pub const READ_SOURCE: &str = "read";
/// The reason a read's phishing verdict gives; its evidence is the model.
pub const READ_PHISHING: &str = "read.phishing";

/// Scout's read found `message` to be phishing: store it as a `suspicious`
/// answer of `true` of source [`READ_SOURCE`] that acted, so every check of
/// a suspicious message honours it as it honours the decide pass's
/// (campbooks-cloud#440). It has no confidence: the read answers yes or no.
/// `state_version` is the read's prompt version. Stored once per message;
/// `true` when this call stored it. Only a "yes" is ever stored: a read never
/// clears or weakens a warning.
pub async fn record_read_verdict(
    conn: &mut PgConnection,
    workspace: WorkspaceId,
    (message, conversation): (MessageId, ConversationId),
    model: &str,
    state_version: i16,
) -> Result<bool, sqlx::Error> {
    let reasons = json!([{ "rule": READ_PHISHING, "evidence": model }]);
    let stored = sqlx::query(
        "INSERT INTO conversations.decisions
             (id, workspace_id, message_id, conversation_id, question, source, strategy,
              value, options, model, reasons, acted, state_version)
         VALUES ($1, $2, $3, $4, $5, $6, 'read_message', 'true'::jsonb, '[\"false\", \"true\"]',
                 $7, $8, true, $9)
         ON CONFLICT (message_id, question, source) DO NOTHING",
    )
    .bind(DecisionId::new())
    .bind(workspace.as_uuid())
    .bind(message)
    .bind(conversation)
    .bind(triage::SUSPICIOUS)
    .bind(READ_SOURCE)
    .bind(model)
    .bind(reasons)
    .bind(state_version)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(stored == 1)
}
