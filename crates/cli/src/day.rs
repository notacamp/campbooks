//! `home`, `inbox`, `tasks` and `today`/`tomorrow`/`day`: the person's day,
//! read from the API and printed in plain words (or as JSON, the API's own
//! objects joined).

use chrono::{NaiveDate, Utc};
use serde_json::json;

use crate::{
    commands::usage,
    ctx::Ctx,
    dates,
    error::{Error, Result},
    read::{Api, ConversationSummary, Entry, EventView, ItemView, Rec, Record, TaskView},
    table::{self, Row, clip},
};

/// Home's bands, in the order Home shows them.
const BANDS: [&str; 4] = ["now", "today", "week", "whenever"];
/// The reasons the catalogue names.
const REASONS: [&str; 8] = [
    "review",
    "reply",
    "decide",
    "do",
    "pay",
    "nudge",
    "worth_a_look",
    "waiting",
];
/// The widest a sender or a task title is printed.
const WHO: usize = 28;
/// The widest a subject is printed.
const DETAIL: usize = 48;
/// The widest an event or task title is printed.
const TITLE: usize = 60;
/// The most pages `inbox --unread` reads to find enough unread ones.
const UNREAD_PAGES: usize = 5;
/// The most `inbox` reads in one page.
const PAGE: u32 = 100;

/// Which day a day command shows.
pub enum Which {
    /// This machine's today.
    Today,
    /// The day after.
    Tomorrow,
    /// The day typed (`YYYY-MM-DD`, `today` or `tomorrow`).
    On(String),
}

/// What `inbox` was asked for.
pub struct InboxOptions {
    /// Only this stream.
    pub stream: Option<String>,
    /// Only conversations with unread messages.
    pub unread: bool,
    /// At most this many.
    pub limit: u32,
}

/// What `tasks` was asked for.
pub struct TaskOptions {
    /// Only overdue tasks.
    pub overdue: bool,
    /// Only tasks due this day.
    pub due: Option<String>,
    /// Only tasks with no due day.
    pub undated: bool,
}

fn bad_date(ctx: &Ctx, value: &str) -> Error {
    usage("bad_date", ctx.m.t("errors.bad_date", &[("value", value)]))
}

fn day_from(ctx: &Ctx, text: &str, today: NaiveDate) -> Result<NaiveDate> {
    dates::parse_day(text, today).ok_or_else(|| bad_date(ctx, text))
}

// -------------------------------------------------------------------- words

/// A reason in a word: "Reply", "Pay"… Anything the catalogue doesn't name
/// is shown as the API wrote it.
fn reason_label(ctx: &Ctx, reason: &str) -> String {
    if REASONS.contains(&reason) {
        ctx.m.t(&format!("reasons.{reason}"), &[])
    } else {
        reason.to_owned()
    }
}

/// A plural message: `key_one` for one, `key_other` for the rest.
fn counted(ctx: &Ctx, key: &str, count: i64, extra: &[(&str, &str)]) -> String {
    let suffix = if count == 1 { "one" } else { "other" };
    let count = count.to_string();
    let mut args = vec![("count", count.as_str())];
    args.extend_from_slice(extra);
    ctx.m.t(&format!("{key}_{suffix}"), &args)
}

/// Why an item is in its band, in Home's own words.
fn why(ctx: &Ctx, item: &ItemView, name: Option<&str>, today: NaiveDate) -> String {
    let Some(reason) = &item.band_reason else {
        return String::new();
    };
    let t = |key: &str| ctx.m.t(key, &[]);
    let named = name.filter(|name| !name.is_empty());
    let on = reason.on.as_deref().and_then(dates::parse_iso);
    let day = on.map(|on| dates::reason_day(&ctx.m, on, today));
    let with_name = |key: &str, plain: &str, extra: &[(&str, &str)]| {
        let mut args = extra.to_vec();
        match named {
            Some(name) => {
                args.push(("name", name));
                ctx.m.t(key, &args)
            }
            None => ctx.m.t(plain, &args),
        }
    };
    match (reason.rule.as_str(), day.as_deref()) {
        ("warning", _) => t("why.warning"),
        ("overdue", _) => counted(ctx, "why.overdue", reason.days.unwrap_or(1), &[]),
        ("due_today", _) => t("why.dueToday"),
        ("due_tomorrow", _) => t("why.dueTomorrow"),
        ("event_today", _) => t("why.eventToday"),
        ("event_tomorrow", _) => t("why.eventTomorrow"),
        ("event_on", Some(day)) => ctx.m.t("why.eventOn", &[("date", day)]),
        ("planned_today", _) => t("why.plannedToday"),
        ("nudge_due", Some(day)) if on.is_some_and(|on| on < today) => {
            with_name("why.nudgeDue", "why.nudgeDueNoName", &[("date", day)])
        }
        ("nudge_due", _) => with_name("why.nudgeDueToday", "why.nudgeDueTodayNoName", &[]),
        ("waited", _) => {
            let count = reason.days.unwrap_or(3);
            let key = if named.is_some() {
                "why.waited"
            } else {
                "why.waitedNoName"
            };
            counted(ctx, key, count, &[("name", named.unwrap_or_default())])
        }
        ("due_on", Some(day)) => ctx.m.t("why.dueOn", &[("date", day)]),
        ("waiting_answer", _) => with_name("why.waitingAnswer", "why.waitingAnswerNoName", &[]),
        ("kept_by_rule", _) => t("why.keptByRule"),
        ("event_on" | "due_on", None) | ("no_date", _) => t("why.noDate"),
        _ => String::new(),
    }
}

/// Whether an item is a warning or overdue: drawn in red.
fn pressing(item: &ItemView) -> bool {
    item.band_reason
        .as_ref()
        .is_some_and(|reason| reason.rule == "warning" || reason.rule == "overdue")
}

/// Who a conversation's newest message is from, as a line says it.
fn sender(ctx: &Ctx, conversation: &ConversationSummary) -> String {
    if conversation.latest_from_you {
        return ctx.m.t("inbox.you", &[]);
    }
    conversation
        .latest_from
        .as_ref()
        .map(|from| match from.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => from.address.clone(),
        })
        .unwrap_or_default()
}

/// The first name of the person a conversation's newest message is from.
fn first_name(conversation: &ConversationSummary) -> Option<String> {
    if conversation.latest_from_you {
        return None;
    }
    conversation
        .latest_from
        .as_ref()?
        .name
        .as_deref()?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

fn subject(ctx: &Ctx, conversation: &ConversationSummary) -> String {
    if conversation.subject.trim().is_empty() {
        ctx.m.t("inbox.no_subject", &[])
    } else {
        conversation.subject.clone()
    }
}

/// An item's cells: its reason, what it is about, the detail, and why.
fn item_cells(ctx: &Ctx, entry: &Entry, today: NaiveDate) -> Vec<String> {
    let item = &entry.item.view;
    let reason = reason_label(ctx, &item.reason);
    match &entry.record {
        Some(Record::Conversation(found)) => {
            let name = first_name(&found.view);
            vec![
                reason,
                clip(&sender(ctx, &found.view), WHO),
                clip(&subject(ctx, &found.view), DETAIL),
                why(ctx, item, name.as_deref(), today),
            ]
        }
        Some(Record::Task(found)) => vec![
            reason,
            clip(&found.view.title, WHO + DETAIL),
            String::new(),
            why(ctx, item, None, today),
        ],
        None => vec![
            reason,
            String::new(),
            String::new(),
            why(ctx, item, None, today),
        ],
    }
}

/// The band an item is shown under: Whenever for one without a known band.
fn band_of(item: &ItemView) -> &'static str {
    BANDS
        .into_iter()
        .find(|band| item.band.as_deref() == Some(band))
        .unwrap_or("whenever")
}

fn band_name(ctx: &Ctx, band: &str) -> String {
    ctx.m.t(&format!("bands.{band}"), &[])
}

/// A task's note: late, due, or planned.
fn task_note(ctx: &Ctx, task: &TaskView, today: NaiveDate) -> (String, bool) {
    let due = task.due_on.as_deref().and_then(dates::parse_iso);
    if let Some(due) = due {
        if task.overdue || due < today {
            let late = (today - due).num_days().max(1);
            return (counted(ctx, "tasks.late", late, &[]), true);
        }
        let day = dates::relative_day(&ctx.m, due, today);
        return (ctx.m.t("tasks.due", &[("day", &day)]), false);
    }
    if let Some(plan) = task.plan_on.as_deref().and_then(dates::parse_iso) {
        let day = dates::relative_day(&ctx.m, plan, today);
        return (ctx.m.t("tasks.planned", &[("day", &day)]), false);
    }
    (String::new(), task.overdue)
}

fn task_row(ctx: &Ctx, task: &TaskView, today: NaiveDate) -> Row {
    let (note, alert) = task_note(ctx, task, today);
    Row::new(vec![clip(&task.title, TITLE), note]).alert(alert)
}

fn print_lines(ctx: &mut Ctx, lines: &[String]) {
    for line in lines {
        ctx.out.line(line);
    }
}

// --------------------------------------------------------------------- home

/// What needs the person, in Home's order and bands.
pub async fn home(ctx: &mut Ctx) -> Result<()> {
    let (entries, counts, elsewhere) = {
        let api = Api::open(ctx).await?;
        let (items, counts, elsewhere) = api.attention().await?;
        (api.join(items).await?, counts, elsewhere)
    };
    if ctx.out.json {
        let items: Vec<_> = entries.iter().map(Entry::json).collect();
        ctx.out.data(&json!({
            "items": items, "counts": counts, "tasks_elsewhere": elsewhere,
        }));
        return Ok(());
    }
    let today = dates::today();
    let mut lines = vec![ctx.out.bold(&ctx.m.t("home.title", &[]))];
    let mut shown = false;
    for band in BANDS {
        let rows: Vec<Row> = entries
            .iter()
            .filter(|entry| band_of(&entry.item.view) == band)
            .map(|entry| Row::new(item_cells(ctx, entry, today)).alert(pressing(&entry.item.view)))
            .collect();
        if rows.is_empty() {
            continue;
        }
        shown = true;
        lines.push(String::new());
        lines.push(ctx.out.bold(&band_name(ctx, band)));
        lines.extend(table::render(&ctx.out, &rows, "  "));
    }
    if !shown {
        lines.push(String::new());
        lines.push(ctx.m.t("home.nothing", &[]));
    }
    print_lines(ctx, &lines);
    Ok(())
}

// -------------------------------------------------------------------- inbox

/// The inbox, newest first.
pub async fn inbox(ctx: &mut Ctx, options: &InboxOptions) -> Result<()> {
    let wanted = options.limit as usize;
    let found: Vec<Rec<ConversationSummary>> = {
        let api = Api::open(ctx).await?;
        let stream = options.stream.as_deref();
        if options.unread {
            let mut found = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..UNREAD_PAGES {
                let (page, next) = api.conversations(stream, PAGE, cursor.as_deref()).await?;
                found.extend(page.into_iter().filter(|c| c.view.unread_count > 0));
                cursor = next;
                if found.len() >= wanted || cursor.is_none() {
                    break;
                }
            }
            found.truncate(wanted);
            found
        } else {
            let (mut page, _) = api
                .conversations(stream, options.limit.min(PAGE), None)
                .await?;
            page.truncate(wanted);
            page
        }
    };
    if ctx.out.json {
        let conversations: Vec<_> = found.iter().map(|c| &c.raw).collect();
        ctx.out.data(&json!({ "conversations": conversations }));
        return Ok(());
    }
    if found.is_empty() {
        let line = ctx.m.t("inbox.nothing", &[]);
        ctx.out.line(&line);
        return Ok(());
    }
    let now = Utc::now();
    let rows: Vec<Row> = found
        .iter()
        .map(|found| {
            let c = &found.view;
            Row::new(vec![
                if c.unread_count > 0 { "\u{25cf}" } else { " " }.to_owned(),
                clip(&sender(ctx, c), WHO),
                clip(&subject(ctx, c), DETAIL),
                dates::age(&ctx.m, &c.last_message_at, now),
                c.need
                    .as_ref()
                    .map(|need| reason_label(ctx, &need.reason))
                    .unwrap_or_default(),
            ])
        })
        .collect();
    let lines = table::render(&ctx.out, &rows, "");
    print_lines(ctx, &lines);
    Ok(())
}

// -------------------------------------------------------------------- tasks

/// The person's open tasks, overdue first.
pub async fn tasks(ctx: &mut Ctx, options: &TaskOptions) -> Result<()> {
    let today = dates::today();
    let mut filters: Vec<(&str, String)> = Vec::new();
    if options.overdue {
        filters.push(("overdue", "true".to_owned()));
    }
    if let Some(text) = &options.due {
        let day = dates::iso(day_from(ctx, text, today)?);
        filters.push(("due_from", day.clone()));
        filters.push(("due_to", day));
    }
    if options.undated {
        filters.push(("undated", "true".to_owned()));
    }
    let found = Api::open(ctx).await?.tasks(&filters).await?;
    if ctx.out.json {
        let tasks: Vec<_> = found.iter().map(|task| &task.raw).collect();
        ctx.out.data(&json!({ "tasks": tasks }));
        return Ok(());
    }
    if found.is_empty() {
        let line = ctx.m.t("tasks.nothing", &[]);
        ctx.out.line(&line);
        return Ok(());
    }
    let rows: Vec<Row> = found
        .iter()
        .map(|task| task_row(ctx, &task.view, today))
        .collect();
    let lines = table::render(&ctx.out, &rows, "");
    print_lines(ctx, &lines);
    Ok(())
}

// ---------------------------------------------------------------------- day

/// One day: its events, the tasks due or planned for it, and what needs an
/// answer.
pub async fn day(ctx: &mut Ctx, which: &Which) -> Result<()> {
    let today = dates::today();
    let chosen = match which {
        Which::Today => today,
        Which::Tomorrow => today.succ_opt().ok_or_else(|| ctx.internal("date"))?,
        Which::On(text) => day_from(ctx, text, today)?,
    };
    let next = chosen
        .succ_opt()
        .ok_or_else(|| bad_date(ctx, &dates::iso(chosen)))?;
    let (mut events, tasks, needs) = {
        let api = Api::open(ctx).await?;
        let events = api.events(&dates::iso(chosen), &dates::iso(next)).await?;
        let tasks: Vec<Rec<TaskView>> = api
            .tasks(&[])
            .await?
            .into_iter()
            .filter(|task| on_day(&task.view, chosen))
            .collect();
        let (items, _, _) = api.attention().await?;
        let asking: Vec<Rec<ItemView>> = items
            .into_iter()
            .filter(|item| needs_answer(&item.view, chosen, today))
            .collect();
        (events, tasks, api.join(asking).await?)
    };
    events.sort_by_key(|event| {
        (
            !event.view.all_day,
            dates::instant(&event.view.starts),
            event.view.starts.clone(),
        )
    });
    if ctx.out.json {
        let events: Vec<_> = events.iter().map(|event| &event.raw).collect();
        let tasks: Vec<_> = tasks.iter().map(|task| &task.raw).collect();
        let needs: Vec<_> = needs.iter().map(Entry::json).collect();
        ctx.out.data(&json!({
            "date": dates::iso(chosen),
            "events": events, "tasks": tasks, "needs_you": needs,
        }));
        return Ok(());
    }
    let mut lines = vec![ctx.out.bold(&dates::long(&ctx.m, chosen))];
    lines.push(String::new());
    let rows: Vec<Row> = events
        .iter()
        .map(|event| event_row(ctx, &event.view))
        .collect();
    section(
        ctx,
        &mut lines,
        "day.calendar",
        "day.nothing_calendar",
        &rows,
    );
    lines.push(String::new());
    let rows: Vec<Row> = tasks
        .iter()
        .map(|task| task_row(ctx, &task.view, today))
        .collect();
    section(ctx, &mut lines, "day.tasks", "day.nothing_tasks", &rows);
    lines.push(String::new());
    let rows: Vec<Row> = needs
        .iter()
        .map(|entry| {
            let mut cells = vec![band_name(ctx, band_of(&entry.item.view))];
            cells.extend(item_cells(ctx, entry, today));
            Row::new(cells).alert(pressing(&entry.item.view))
        })
        .collect();
    section(
        ctx,
        &mut lines,
        "day.needs_you",
        "day.nothing_needs_you",
        &rows,
    );
    print_lines(ctx, &lines);
    Ok(())
}

/// Whether a task is due on `day`, or planned for it.
fn on_day(task: &TaskView, day: NaiveDate) -> bool {
    let is = |text: &Option<String>| text.as_deref().and_then(dates::parse_iso) == Some(day);
    is(&task.due_on) || (task.plan == "date" && is(&task.plan_on))
}

/// Whether Home's item needs an answer on `day`: for today, what is in Now
/// or Today; for another day, what is due that day.
fn needs_answer(item: &ItemView, day: NaiveDate, today: NaiveDate) -> bool {
    if day == today {
        matches!(item.band.as_deref(), Some("now" | "today"))
    } else {
        item.due_on.as_deref().and_then(dates::parse_iso) == Some(day)
    }
}

fn event_row(ctx: &Ctx, event: &EventView) -> Row {
    let when = if event.all_day {
        ctx.m.t("day.all_day", &[])
    } else {
        match (dates::clock(&event.starts), dates::clock(&event.ends)) {
            (Some(start), Some(end)) => format!("{start}\u{2013}{end}"),
            (Some(start), None) => start,
            _ => String::new(),
        }
    };
    let title = match event.place.as_deref().map(str::trim) {
        Some(place) if !place.is_empty() => format!("{} \u{b7} {place}", event.title),
        _ => event.title.clone(),
    };
    Row::new(vec![when, clip(&title, TITLE)])
}

/// A titled section: its rows, or its "nothing" line.
fn section(ctx: &Ctx, lines: &mut Vec<String>, title: &str, nothing: &str, rows: &[Row]) {
    lines.push(ctx.out.bold(&ctx.m.t(title, &[])));
    if rows.is_empty() {
        lines.push(format!("  {}", ctx.m.t(nothing, &[])));
    } else {
        lines.extend(table::render(&ctx.out, rows, "  "));
    }
}
