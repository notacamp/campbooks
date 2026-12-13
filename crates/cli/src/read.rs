//! Reading the day from the API: the endpoints the day commands call, the
//! fields they read from each answer, and Home's join of an item with its
//! record. Reads only; nothing here changes anything.
//!
//! The answers stay as the API sent them (`raw`), so `--json` prints the
//! API's own objects; the typed views name only the fields the commands
//! read, and `schema.rs` keeps those names in step with `openapi.json`.

use secrecy::ExposeSecret as _;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use url::Url;

use crate::{
    ctx::Ctx,
    dates,
    error::Result,
    session::{self, Session},
    workspaces,
};

/// The most ids one batched read takes.
pub const BATCH: usize = 100;

/// `conversations.conversation`: the record type of a conversation.
pub const CONVERSATION: &str = "conversations.conversation";
/// `tasks.task`: the record type of a task.
pub const TASK: &str = "tasks.task";

/// A reference to a record: the `RecordRef` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRef {
    /// `<module>.<record>`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The id within its module.
    pub id: String,
}

/// An open Home item: the fields of the `ItemView` schema the CLI reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemView {
    /// The record it is about.
    pub record: RecordRef,
    /// Why: `reply`, `decide`, `do`, `pay`, `nudge`, `review`…
    pub reason: String,
    /// Where it stands: `now`, `today`, `week` or `whenever`.
    #[serde(default)]
    pub band: Option<String>,
    /// Why it is in that band.
    #[serde(default)]
    pub band_reason: Option<BandReason>,
    /// When it is due.
    #[serde(default)]
    pub due_on: Option<String>,
    /// Whether the due date has passed.
    #[serde(default)]
    pub overdue: bool,
}

/// Why an item is in its band: the `BandReason` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BandReason {
    /// The rule (`overdue`, `due_today`, `waited`…).
    pub rule: String,
    /// Days late or waited.
    #[serde(default)]
    pub days: Option<i64>,
    /// The day it names.
    #[serde(default)]
    pub on: Option<String>,
}

/// `GET …/attention`: the `AttentionList` schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct AttentionList {
    /// The items, as the API sent them.
    pub items: Vec<Value>,
    /// Open items per reason.
    pub counts: Value,
    /// Task items left off for not being for today.
    #[serde(default)]
    pub tasks_elsewhere: Option<i64>,
}

/// A sender or recipient: the `Address` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Address {
    /// The address.
    pub address: String,
    /// The display name, when the message gave one.
    #[serde(default)]
    pub name: Option<String>,
}

/// What a conversation needs from its inbox's members: the fields of the
/// `NeedView` schema the CLI reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeedView {
    /// Why: `reply`, `do`, `pay`, `review`…
    pub reason: String,
}

/// A conversation in a list: the fields of the `ConversationSummary` schema
/// the CLI reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationSummary {
    /// The conversation.
    pub id: String,
    /// The first message's subject.
    pub subject: String,
    /// Unread inbound messages.
    #[serde(default)]
    pub unread_count: i64,
    /// When its newest message was sent.
    pub last_message_at: String,
    /// The sender of the newest message.
    #[serde(default)]
    pub latest_from: Option<Address>,
    /// Whether the newest message is one the inbox sent.
    #[serde(default)]
    pub latest_from_you: bool,
    /// What it needs, while it needs something.
    #[serde(default)]
    pub need: Option<NeedView>,
}

/// `GET …/conversations`: the `ConversationList` schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConversationList {
    /// The conversations, as the API sent them.
    pub conversations: Vec<Value>,
    /// The cursor of the next page, if there is one.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// A task: the fields of the `TaskView` schema the CLI reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskView {
    /// The task.
    pub id: String,
    /// What to do.
    pub title: String,
    /// Whether it is open and its due day has passed.
    #[serde(default)]
    pub overdue: bool,
    /// The day it is due.
    #[serde(default)]
    pub due_on: Option<String>,
    /// `none`, `date` or `later`.
    pub plan: String,
    /// The planned day, for `date`.
    #[serde(default)]
    pub plan_on: Option<String>,
}

/// `GET …/tasks`: the `TaskList` schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct TaskList {
    /// The tasks, as the API sent them.
    pub tasks: Vec<Value>,
}

/// An event: the fields of the `EventView` schema the CLI reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventView {
    /// The event.
    pub id: String,
    /// Its title.
    pub title: String,
    /// Whether it lasts whole days.
    #[serde(default)]
    pub all_day: bool,
    /// When it starts.
    pub starts: String,
    /// When it ends.
    pub ends: String,
    /// Where it is.
    #[serde(default)]
    pub place: Option<String>,
}

/// `GET …/schedule/events`: the `EventList` schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct EventList {
    /// The events, as the API sent them.
    pub events: Vec<Value>,
    /// Whether more matched than the limit allowed.
    #[serde(default)]
    pub truncated: bool,
}

/// A record read from the API: what it said, and the typed fields.
#[derive(Debug, Clone)]
pub struct Rec<T> {
    /// The object as the API sent it.
    pub raw: Value,
    /// The fields the CLI reads.
    pub view: T,
}

/// The records of `values` the CLI can read; one it can't is left out.
pub fn decode<T: DeserializeOwned>(values: Vec<Value>) -> Vec<Rec<T>> {
    values
        .into_iter()
        .filter_map(|raw| {
            serde_json::from_value(raw.clone())
                .ok()
                .map(|view| Rec { raw, view })
        })
        .collect()
}

/// What an item is about, when it could be read.
#[derive(Debug, Clone)]
pub enum Record {
    /// A conversation.
    Conversation(Rec<ConversationSummary>),
    /// A task.
    Task(Rec<TaskView>),
}

impl Record {
    /// The object as the API sent it.
    pub fn raw(&self) -> &Value {
        match self {
            Self::Conversation(rec) => &rec.raw,
            Self::Task(rec) => &rec.raw,
        }
    }
}

/// A Home item with its record, if the record could be read.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The item.
    pub item: Rec<ItemView>,
    /// What it is about; `None` for a type the CLI doesn't know or a record
    /// the person may not see.
    pub record: Option<Record>,
}

impl Entry {
    /// The joined pair, as `--json` prints it.
    pub fn json(&self) -> Value {
        serde_json::json!({
            "item": self.item.raw,
            "record": self.record.as_ref().map(Record::raw),
        })
    }
}

/// The API, for one run: the session and the workspace it reads.
pub struct Api<'a> {
    ctx: &'a Ctx,
    session: Session,
    workspace: String,
}

impl<'a> Api<'a> {
    /// Sign in and pick the workspace.
    pub async fn open(ctx: &'a Ctx) -> Result<Self> {
        let session = session::open(ctx).await?;
        let workspace = workspaces::selected_id(ctx, &session).await?;
        Ok(Self {
            ctx,
            session,
            workspace,
        })
    }

    /// `GET /api/v1/w/{workspace}/{resource}` with `query`, as JSON.
    pub async fn get(&self, resource: &str, query: &[(&str, String)]) -> Result<Value> {
        let mut url = Url::parse(self.session.origin.as_str())
            .map_err(|_| self.ctx.internal("request address"))?;
        url.path_segments_mut()
            .map_err(|()| self.ctx.internal("request address"))?
            .extend(["api", "v1", "w", self.workspace.as_str()])
            .extend(resource.split('/'));
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(name, value)| (*name, value.as_str())));
        }
        let token = self.session.token().expose_secret();
        let request = self.ctx.http.get(url.clone()).bearer_auth(token);
        let reply = self.ctx.send(request, url.as_str()).await?;
        if !reply.status.is_success() {
            return Err(self.ctx.answer_error(&reply));
        }
        serde_json::from_slice(&reply.body).map_err(|_| self.ctx.internal("answer"))
    }

    /// Decode a whole answer as `T`.
    fn parse<T: DeserializeOwned>(&self, document: Value) -> Result<T> {
        serde_json::from_value(document).map_err(|_| self.ctx.internal("answer"))
    }

    /// Home's open items, in Home's order, with a wait left out (Home never
    /// lists one).
    pub async fn attention(&self) -> Result<(Vec<Rec<ItemView>>, Value, Option<i64>)> {
        let document = self
            .get(
                "attention",
                &[
                    ("state", "open".to_owned()),
                    ("utc_offset", dates::utc_offset_minutes().to_string()),
                ],
            )
            .await?;
        let list: AttentionList = self.parse(document)?;
        let mut items = decode::<ItemView>(list.items);
        items.retain(|item| item.view.reason != "waiting");
        Ok((items, list.counts, list.tasks_elsewhere))
    }

    /// One page of the inbox, and the cursor of the next.
    pub async fn conversations(
        &self,
        stream: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<(Vec<Rec<ConversationSummary>>, Option<String>)> {
        let mut query = vec![("limit", limit.to_string())];
        if let Some(stream) = stream {
            query.push(("stream", stream.to_owned()));
        }
        if let Some(cursor) = cursor {
            query.push(("cursor", cursor.to_owned()));
        }
        let document = self.get("conversations", &query).await?;
        let list: ConversationList = self.parse(document)?;
        Ok((decode(list.conversations), list.next_cursor))
    }

    /// The open tasks matching `filters`, overdue first.
    pub async fn tasks(&self, filters: &[(&str, String)]) -> Result<Vec<Rec<TaskView>>> {
        let mut query = vec![
            ("state", "open".to_owned()),
            ("utc_offset", dates::utc_offset_minutes().to_string()),
        ];
        query.extend(filters.iter().cloned());
        let list: TaskList = self.parse(self.get("tasks", &query).await?)?;
        Ok(decode(list.tasks))
    }

    /// The events from the start of `from` to the start of `to` (days, so
    /// the instance cuts them in the person's own time zone).
    pub async fn events(&self, from: &str, to: &str) -> Result<Vec<Rec<EventView>>> {
        let query = [("from", from.to_owned()), ("to", to.to_owned())];
        let list: EventList = self.parse(self.get("schedule/events", &query).await?)?;
        Ok(decode(list.events))
    }

    /// Join each item with its record: the conversations and the tasks it
    /// names are read by id, at most [`BATCH`] to a call. A record that
    /// isn't returned, or isn't of a known type, leaves the item alone.
    pub async fn join(&self, items: Vec<Rec<ItemView>>) -> Result<Vec<Entry>> {
        let ids = |kind: &str| -> Vec<String> {
            let mut ids: Vec<String> = Vec::new();
            for item in &items {
                if item.view.record.kind == kind && !ids.contains(&item.view.record.id) {
                    ids.push(item.view.record.id.clone());
                }
            }
            ids
        };
        let mut conversations: Vec<Rec<ConversationSummary>> = Vec::new();
        for chunk in ids(CONVERSATION).chunks(BATCH) {
            let query = [("ids", chunk.join(","))];
            let list: ConversationList = self.parse(self.get("conversations", &query).await?)?;
            conversations.extend(decode(list.conversations));
        }
        let mut tasks: Vec<Rec<TaskView>> = Vec::new();
        for chunk in ids(TASK).chunks(BATCH) {
            let query = [
                ("ids", chunk.join(",")),
                ("utc_offset", dates::utc_offset_minutes().to_string()),
            ];
            let list: TaskList = self.parse(self.get("tasks", &query).await?)?;
            tasks.extend(decode(list.tasks));
        }
        Ok(items
            .into_iter()
            .map(|item| {
                let id = &item.view.record.id;
                let record = match item.view.record.kind.as_str() {
                    CONVERSATION => conversations
                        .iter()
                        .find(|found| found.view.id == *id)
                        .cloned()
                        .map(Record::Conversation),
                    TASK => tasks
                        .iter()
                        .find(|found| found.view.id == *id)
                        .cloned()
                        .map(Record::Task),
                    _ => None,
                };
                Entry { item, record }
            })
            .collect())
    }
}
