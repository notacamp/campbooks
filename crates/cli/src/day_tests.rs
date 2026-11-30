//! The day commands end to end against a stand-in API (wiremock): Home's
//! join and its batches, the inbox and its paging, the tasks filters, a day's
//! agenda, an empty day, Portuguese output and the refusals.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{Duration as Span, Local, NaiveDate, TimeZone as _, Utc};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path_regex},
};

use crate::{
    ctx::{Runtime, Vars},
    dates, execute,
    flow_tests::SharedBuf,
    fsutil::tests::TestDir,
    output::Out,
    secrets::FileSecrets,
};

/// What the stand-in API answers with.
#[derive(Default)]
struct Fixtures {
    attention: Vec<Value>,
    conversations: Vec<Value>,
    inbox_pages: Vec<Vec<Value>>,
    tasks: Vec<Value>,
    events: Vec<Value>,
}

type Calls = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

struct Api {
    server: MockServer,
    calls: Calls,
    dir: TestDir,
}

struct Run {
    code: i32,
    out: String,
    err: String,
}

/// A line with its columns' padding squeezed.
fn words(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ids_of(request: &Request) -> Vec<String> {
    request
        .url
        .query_pairs()
        .find(|(name, _)| name == "ids")
        .map(|(_, ids)| ids.split(',').map(str::to_owned).collect())
        .unwrap_or_default()
}

impl Api {
    async fn start(fixtures: Fixtures) -> Self {
        let server = MockServer::start().await;
        let calls: Calls = Arc::default();
        let seen = calls.clone();
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/"))
            .respond_with(move |request: &Request| {
                let query: HashMap<String, String> = request
                    .url
                    .query_pairs()
                    .map(|(name, value)| (name.into_owned(), value.into_owned()))
                    .collect();
                let route = request.url.path().to_owned();
                seen.lock().unwrap().push((route.clone(), query.clone()));
                let by_id = |all: &[Value]| -> Vec<Value> {
                    let wanted = ids_of(request);
                    all.iter()
                        .filter(|each| wanted.iter().any(|id| each["id"] == *id))
                        .cloned()
                        .collect()
                };
                let body = if route == "/api/v1/workspaces" {
                    json!({"workspaces": [
                        {"id": "w-home", "name": "Home", "kind": "personal", "role": "owner"},
                    ]})
                } else if route.ends_with("/attention") {
                    json!({"items": fixtures.attention, "counts": [
                        {"reason": "reply", "count": 1},
                    ], "tasks_elsewhere": 2})
                } else if route.ends_with("/conversations") {
                    if query.contains_key("ids") {
                        json!({"conversations": by_id(&fixtures.conversations)})
                    } else {
                        let page: usize = query
                            .get("cursor")
                            .and_then(|cursor| cursor.trim_start_matches('p').parse().ok())
                            .unwrap_or(0);
                        let next = (page + 1 < fixtures.inbox_pages.len())
                            .then(|| format!("p{}", page + 1));
                        json!({
                            "conversations": fixtures.inbox_pages.get(page).cloned().unwrap_or_default(),
                            "next_cursor": next,
                        })
                    }
                } else if route.ends_with("/tasks") {
                    if query.contains_key("ids") {
                        json!({"tasks": by_id(&fixtures.tasks)})
                    } else {
                        json!({"tasks": fixtures.tasks})
                    }
                } else if route.ends_with("/schedule/events") {
                    json!({"events": fixtures.events, "truncated": false})
                } else {
                    return ResponseTemplate::new(404);
                };
                ResponseTemplate::new(200).set_body_json(body)
            })
            .mount(&server)
            .await;
        Self {
            server,
            calls,
            dir: TestDir::new(),
        }
    }

    async fn run_as(&self, token: bool, args: &[&str]) -> Run {
        let (out, err) = (SharedBuf::default(), SharedBuf::default());
        let mut vars = vec![
            ("LANG".to_owned(), "en_US.UTF-8".to_owned()),
            ("CAMPBOOKS_INSTANCE".to_owned(), self.server.uri()),
            (
                "CAMPBOOKS_CONFIG_DIR".to_owned(),
                self.dir.0.display().to_string(),
            ),
        ];
        if token {
            vars.push(("CAMPBOOKS_TOKEN".to_owned(), "test-token-123".to_owned()));
        }
        let runtime = Runtime {
            vars: Vars::from_pairs(vars),
            config_dir: Some(self.dir.0.clone()),
            secrets: Box::new(FileSecrets::new(self.dir.0.join("credentials.json"))),
            browser: Arc::new(|_| false),
            out: Out::new(Box::new(out.clone()), Box::new(err.clone()), false, false),
            login_timeout: Duration::from_secs(5),
        };
        let words = ["campbooks", "--workspace", "w-home"]
            .into_iter()
            .chain(args.iter().copied())
            .map(Into::into)
            .collect();
        let code = execute(words, runtime).await;
        Run {
            code,
            out: out.text(),
            err: err.text(),
        }
    }

    async fn run(&self, args: &[&str]) -> Run {
        self.run_as(true, args).await
    }

    /// The queries of the calls to the API path ending in `route`.
    fn queries(&self, route: &str) -> Vec<HashMap<String, String>> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(path, _)| path.ends_with(route))
            .map(|(_, query)| query.clone())
            .collect()
    }
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(self.out.trim()).unwrap_or_else(|_| panic!("JSON: {}", self.out))
    }

    fn lines(&self) -> Vec<&str> {
        self.out.lines().collect()
    }

    fn line_with(&self, needle: &str) -> &str {
        self.out
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in\n{}", self.out))
    }

    fn at(&self, needle: &str) -> usize {
        self.out
            .lines()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in\n{}", self.out))
    }
}

// ----------------------------------------------------------------- fixtures

fn item(kind: &str, id: &str, reason: &str, band: &str, rule: &str, days: Option<i64>) -> Value {
    json!({
        "id": format!("item-{id}"),
        "record": {"type": kind, "id": id},
        "container": {"type": "conversations.inbox", "id": "i-1"},
        "cause": {"type": "conversations.message", "id": "m-1"},
        "reason": reason, "trust": "sure", "overdue": rule == "overdue", "urgent": band == "now",
        "since": "2026-11-20T09:00:00Z", "state": "open",
        "band": band, "band_reason": {"rule": rule, "days": days, "on": null},
    })
}

fn conversation(id: &str, subject: &str, from: Option<&str>, unread: i64, at: &str) -> Value {
    json!({
        "id": id, "inbox_id": "i-1", "subject": subject, "stream": "primary",
        "stream_source": "default", "last_message_at": at, "message_count": 2,
        "unread_count": unread, "starred": false, "archived": false, "trashed": false,
        "spam": false, "sent_to": [], "replied_since_sent": false,
        "latest_from_you": from.is_none(), "snippet": "…", "labels": [],
        "latest_from": from.map(|name| json!({"address": "x@example.com", "name": name})),
    })
}

fn task(id: &str, title: &str, due: Option<NaiveDate>, plan_on: Option<NaiveDate>) -> Value {
    let today = dates::today();
    json!({
        "id": id, "title": title, "verb": "do", "origin": "manual",
        "overdue": due.is_some_and(|due| due < today),
        "plan": if plan_on.is_some() { "date" } else { "none" },
        "plan_on": plan_on.map(dates::iso), "due_on": due.map(dates::iso),
        "state": "open", "assignee": "u-1", "created_by": "u-1", "asks_done": false,
        "revision": 1, "created_at": "2026-11-01T09:00:00Z", "updated_at": "2026-11-01T09:00:00Z",
    })
}

fn local(day: NaiveDate, hour: u32, minute: u32) -> String {
    let naive = day.and_hms_opt(hour, minute, 0).unwrap();
    Local
        .from_local_datetime(&naive)
        .single()
        .unwrap()
        .to_rfc3339()
}

fn event(id: &str, title: &str, starts: &str, ends: &str, place: Option<&str>) -> Value {
    json!({
        "id": id, "calendar_id": "cal-1", "kind": "meeting", "title": title,
        "all_day": false, "starts": starts, "ends": ends, "status": "confirmed",
        "recurring": false, "origin": "provider", "pending": false, "on_provider": true,
        "busy": true, "item_keys": [], "place": place,
    })
}

fn all_day(id: &str, title: &str, day: NaiveDate) -> Value {
    let mut all = event(
        id,
        title,
        &dates::iso(day),
        &dates::iso(day.succ_opt().unwrap()),
        None,
    );
    all["all_day"] = json!(true);
    all
}

/// A Tuesday far enough away never to be today.
fn tuesday() -> NaiveDate {
    NaiveDate::from_ymd_opt(2030, 3, 5).unwrap()
}

// -------------------------------------------------------------------- home

fn morning() -> Fixtures {
    let mut late_task = item("tasks.task", "t1", "pay", "today", "due_today", None);
    late_task["cause"] = json!({"type": "conversations.message", "id": "m-9"});
    Fixtures {
        attention: vec![
            item(
                "conversations.conversation",
                "c1",
                "reply",
                "now",
                "overdue",
                Some(2),
            ),
            late_task,
            item(
                "conversations.conversation",
                "c-gone",
                "decide",
                "week",
                "no_date",
                None,
            ),
            item(
                "pages.page",
                "p1",
                "worth_a_look",
                "whenever",
                "kept_by_rule",
                None,
            ),
        ],
        conversations: vec![conversation(
            "c1",
            "Venue for the March offsite",
            Some("Rita Costa"),
            1,
            "2026-11-28T10:00:00Z",
        )],
        tasks: vec![task(
            "t1",
            "Pay the Lumen Studio invoice",
            Some(dates::today()),
            None,
        )],
        ..Fixtures::default()
    }
}

#[tokio::test]
async fn home_lists_the_items_by_band_with_their_records() {
    let api = Api::start(morning()).await;
    let run = api.run(&["home"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    let (now, today, week, whenever) = (
        run.at("Now"),
        run.at("Today"),
        run.at("This week"),
        run.at("Whenever"),
    );
    assert!(
        now < today && today < week && week < whenever,
        "{}",
        run.out
    );
    let reply = run.line_with("Rita Costa");
    assert!(reply.contains("Reply"), "{reply}");
    assert!(reply.contains("Venue for the March offsite"), "{reply}");
    assert!(reply.ends_with("Overdue \u{b7} 2 days"), "{reply}");
    let pay = run.line_with("Pay the Lumen Studio invoice");
    assert!(pay.trim_start().starts_with("Pay"), "{pay}");
    assert!(pay.ends_with("Due today"), "{pay}");
    // A record the person may not see is shown by its reason alone.
    assert_eq!(words(run.line_with("Decide")), "Decide No date");
    assert_eq!(
        words(run.line_with("Worth a look")),
        "Worth a look Kept here by your rule"
    );
    let offset = dates::utc_offset_minutes().to_string();
    let query = &api.queries("/attention")[0];
    assert_eq!(query["state"], "open");
    assert_eq!(query["utc_offset"], offset);
    assert_eq!(api.queries("/tasks")[0]["utc_offset"], offset);
    assert!(!api.queries("/conversations")[0].contains_key("utc_offset"));
}

#[tokio::test]
async fn home_json_joins_the_records_without_renaming_anything() {
    let api = Api::start(morning()).await;
    let run = api.run(&["--json", "home"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    let document = run.json();
    let items = document["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["item"]["id"], "item-c1");
    assert_eq!(items[0]["record"]["subject"], "Venue for the March offsite");
    assert_eq!(items[1]["record"]["title"], "Pay the Lumen Studio invoice");
    assert!(items[2]["record"].is_null(), "unreadable record");
    assert!(items[3]["record"].is_null(), "unknown record type");
    assert_eq!(document["counts"][0]["reason"], "reply");
    assert_eq!(document["tasks_elsewhere"], 2);
}

#[tokio::test]
async fn home_reads_records_a_hundred_ids_at_a_time() {
    let attention = (0..250)
        .map(|n| {
            item(
                "conversations.conversation",
                &format!("c{n}"),
                "reply",
                "today",
                "due_today",
                None,
            )
        })
        .chain([item(
            "conversations.conversation",
            "c0",
            "reply",
            "today",
            "due_today",
            None,
        )])
        .collect();
    let api = Api::start(Fixtures {
        attention,
        ..Fixtures::default()
    })
    .await;
    let run = api.run(&["home"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    let sizes: Vec<usize> = api
        .queries("/conversations")
        .iter()
        .map(|query| query["ids"].split(',').count())
        .collect();
    assert_eq!(sizes, [100, 100, 50], "a repeated id is asked for once");
    assert!(api.queries("/tasks").is_empty());
}

#[tokio::test]
async fn home_says_when_nothing_needs_you() {
    let api = Api::start(Fixtures::default()).await;
    let run = api.run(&["home"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("Nothing needs you"), "{}", run.out);
}

// ------------------------------------------------------------------- inbox

#[tokio::test]
async fn inbox_lists_conversations_with_their_need_and_age() {
    let recent = (Utc::now() - Span::hours(3)).to_rfc3339();
    let mut needing = conversation("c1", "Lunch on Friday?", Some("Rita Costa"), 2, &recent);
    needing["need"] = json!({
        "reason": "reply", "trust": "sure", "basis": "model", "question": "?",
        "overdue": false, "urgent": false, "message_id": "m-1",
    });
    let mine = conversation("c2", "", None, 0, &recent);
    let api = Api::start(Fixtures {
        inbox_pages: vec![vec![needing, mine]],
        ..Fixtures::default()
    })
    .await;
    let run = api
        .run(&["inbox", "--stream", "updates", "--limit", "5"])
        .await;
    assert_eq!(run.code, 0, "{}", run.err);
    let query = &api.queries("/conversations")[0];
    assert_eq!(
        (query["stream"].as_str(), query["limit"].as_str()),
        ("updates", "5")
    );
    let first = run.line_with("Rita Costa");
    assert!(first.starts_with('\u{25cf}'), "unread mark: {first}");
    assert!(
        first.contains("Lunch on Friday?") && first.contains("3 h"),
        "{first}"
    );
    assert!(first.ends_with("Reply"), "{first}");
    let second = run.line_with("You");
    assert!(
        second.starts_with(' ') && second.contains("(no subject)"),
        "{second}"
    );
    let json = api.run(&["--json", "inbox"]).await.json();
    assert_eq!(json["conversations"].as_array().unwrap().len(), 2);
    assert_eq!(json["conversations"][0]["id"], "c1");
}

#[tokio::test]
async fn inbox_unread_pages_on_until_there_are_enough() {
    let at = "2026-11-28T10:00:00Z";
    let page = |ids: [(&str, i64); 2]| {
        ids.map(|(id, unread)| conversation(id, id, Some("Rita"), unread, at))
            .to_vec()
    };
    let api = Api::start(Fixtures {
        inbox_pages: vec![
            page([("r1", 0), ("u1", 1)]),
            page([("u2", 3), ("r2", 0)]),
            page([("u3", 1), ("u4", 1)]),
        ],
        ..Fixtures::default()
    })
    .await;
    let run = api
        .run(&["--json", "inbox", "--unread", "--limit", "3"])
        .await;
    assert_eq!(run.code, 0, "{}", run.err);
    let ids: Vec<_> = run.json()["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["u1", "u2", "u3"]);
    assert_eq!(api.queries("/conversations").len(), 3);
    assert_eq!(api.queries("/conversations")[0]["limit"], "100");

    let before = api.queries("/conversations").len();
    let run = api
        .run(&["--json", "inbox", "--unread", "--limit", "2"])
        .await;
    assert_eq!(run.json()["conversations"].as_array().unwrap().len(), 2);
    assert_eq!(
        api.queries("/conversations").len() - before,
        2,
        "stops at two pages"
    );

    let before = api.queries("/conversations").len();
    let run = api.run(&["--json", "inbox", "--unread"]).await;
    assert_eq!(run.json()["conversations"].as_array().unwrap().len(), 4);
    assert_eq!(
        api.queries("/conversations").len() - before,
        3,
        "stops at the end"
    );
}

#[tokio::test]
async fn inbox_unread_stops_after_five_pages() {
    let at = "2026-11-28T10:00:00Z";
    let api = Api::start(Fixtures {
        inbox_pages: (0..8)
            .map(|n| vec![conversation(&format!("r{n}"), "read", Some("Rita"), 0, at)])
            .collect(),
        ..Fixtures::default()
    })
    .await;
    let run = api.run(&["inbox", "--unread"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(api.queries("/conversations").len(), 5);
    assert!(run.out.contains("No conversations."), "{}", run.out);
}

#[tokio::test]
async fn inbox_refuses_a_limit_out_of_range() {
    let api = Api::start(Fixtures::default()).await;
    assert_eq!(api.run(&["inbox", "--limit", "0"]).await.code, 2);
    assert_eq!(api.run(&["inbox", "--limit", "101"]).await.code, 2);
    assert!(api.calls.lock().unwrap().is_empty());
}

// ------------------------------------------------------------------- tasks

#[tokio::test]
async fn tasks_pass_their_filters_and_say_when_each_is_due() {
    let today = dates::today();
    let day = |n: i64| today + Span::days(n);
    let api = Api::start(Fixtures {
        tasks: vec![
            task("t1", "Call the bank", Some(day(-2)), None),
            task("t2", "Send the form", Some(today), None),
            task("t3", "Book the venue", Some(day(1)), None),
            task("t4", "Tidy the desk", None, Some(day(1))),
            task("t5", "Think about it", None, None),
        ],
        ..Fixtures::default()
    })
    .await;
    let run = api.run(&["tasks"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.line_with("Call the bank").ends_with("late by 2 days"));
    assert!(run.line_with("Send the form").ends_with("due today"));
    assert!(run.line_with("Book the venue").ends_with("due tomorrow"));
    assert!(run.line_with("Tidy the desk").ends_with("planned tomorrow"));
    assert_eq!(run.line_with("Think about it").trim_end(), "Think about it");
    assert_eq!(run.lines().len(), 5);
    let query = &api.queries("/tasks")[0];
    assert_eq!(query["state"], "open");
    assert_eq!(query["utc_offset"], dates::utc_offset_minutes().to_string());

    api.run(&["tasks", "--overdue"]).await;
    assert_eq!(api.queries("/tasks")[1]["overdue"], "true");
    api.run(&["tasks", "--due", "tomorrow"]).await;
    let tomorrow = dates::iso(day(1));
    assert_eq!(api.queries("/tasks")[2]["due_from"], tomorrow);
    assert_eq!(api.queries("/tasks")[2]["due_to"], tomorrow);
    api.run(&["tasks", "--undated"]).await;
    assert_eq!(api.queries("/tasks")[3]["undated"], "true");
    let bad = api.run(&["tasks", "--due", "someday"]).await;
    assert_eq!(bad.code, 2);
    assert_eq!(api.queries("/tasks").len(), 4, "nothing was sent");
    assert_eq!(api.run(&["tasks", "--undated", "--overdue"]).await.code, 2);

    let json = api.run(&["--json", "tasks"]).await.json();
    assert_eq!(json["tasks"].as_array().unwrap().len(), 5);
    assert_eq!(json["tasks"][0]["id"], "t1");
}

// --------------------------------------------------------------------- day

fn a_day() -> Fixtures {
    let day = tuesday();
    let other = day + Span::days(3);
    Fixtures {
        attention: vec![
            {
                let mut due = item(
                    "conversations.conversation",
                    "c1",
                    "reply",
                    "whenever",
                    "due_on",
                    None,
                );
                due["due_on"] = json!(dates::iso(day));
                due["band_reason"]["on"] = json!(dates::iso(day));
                due
            },
            {
                let mut later = item(
                    "conversations.conversation",
                    "c2",
                    "reply",
                    "now",
                    "overdue",
                    Some(1),
                );
                later["due_on"] = json!(dates::iso(other));
                later
            },
            item(
                "conversations.conversation",
                "c3",
                "decide",
                "now",
                "warning",
                None,
            ),
        ],
        conversations: vec![
            conversation(
                "c1",
                "Venue for the March offsite",
                Some("Rita Costa"),
                1,
                "2026-11-28T10:00:00Z",
            ),
            conversation(
                "c2",
                "Other thing",
                Some("Pedro"),
                1,
                "2026-11-28T10:00:00Z",
            ),
        ],
        tasks: vec![
            task("t1", "Pay the Lumen Studio invoice", Some(day), None),
            task("t2", "Tidy the desk", None, Some(day)),
            task("t3", "Due another day", Some(other), None),
            task("t4", "Planned another day", None, Some(other)),
        ],
        events: vec![
            event(
                "e1",
                "Weekly sync",
                &local(day, 9, 30),
                &local(day, 10, 0),
                Some("Room 2"),
            ),
            all_day("e2", "Rita's birthday", day),
            event(
                "e3",
                "Stand-up",
                &local(day, 8, 0),
                &local(day, 8, 15),
                None,
            ),
        ],
        ..Fixtures::default()
    }
}

#[tokio::test]
async fn a_day_lists_events_tasks_and_what_needs_an_answer() {
    let api = Api::start(a_day()).await;
    let run = api.run(&["day", "2030-03-05"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.lines()[0], "Tuesday 5 March");
    let (calendar, tasks, needs) = (run.at("Calendar"), run.at("Tasks"), run.at("Needs you"));
    assert!(calendar < tasks && tasks < needs, "{}", run.out);
    let (birthday, standup, sync) = (
        run.at("Rita's birthday"),
        run.at("Stand-up"),
        run.at("Weekly sync"),
    );
    assert!(
        calendar < birthday && birthday < standup && standup < sync && sync < tasks,
        "{}",
        run.out
    );
    assert!(
        run.line_with("Rita's birthday")
            .trim_start()
            .starts_with("All day")
    );
    assert!(
        run.line_with("Stand-up")
            .trim_start()
            .starts_with("08:00\u{2013}08:15")
    );
    assert!(
        run.line_with("Weekly sync")
            .contains("09:30\u{2013}10:00  Weekly sync \u{b7} Room 2")
    );
    assert!(
        run.line_with("Pay the Lumen Studio invoice")
            .ends_with("due 5 Mar")
    );
    run.line_with("Tidy the desk");
    assert!(!run.out.contains("another day"), "{}", run.out);
    let reply = run.line_with("Rita Costa");
    assert!(reply.trim_start().starts_with("Whenever"), "{reply}");
    assert!(
        reply.contains("Reply") && reply.contains("Venue for the March offsite"),
        "{reply}"
    );
    assert!(
        !run.out.contains("Pedro"),
        "only what is due that day: {}",
        run.out
    );
    let events = &api.queries("/schedule/events")[0];
    assert_eq!(
        (events["from"].as_str(), events["to"].as_str()),
        ("2030-03-05", "2030-03-06")
    );

    let json = api.run(&["--json", "day", "2030-03-05"]).await.json();
    assert_eq!(json["date"], "2030-03-05");
    let ids = |key: &str| -> Vec<String> {
        json[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|each| each["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        ids("events"),
        ["e2", "e3", "e1"],
        "all-day first, then by time"
    );
    assert_eq!(ids("tasks"), ["t1", "t2"]);
    assert_eq!(json["needs_you"].as_array().unwrap().len(), 1);
    assert_eq!(json["needs_you"][0]["record"]["id"], "c1");
}

#[tokio::test]
async fn today_shows_the_now_and_today_bands() {
    let today = dates::today();
    let api = Api::start(Fixtures {
        attention: vec![
            item(
                "conversations.conversation",
                "c1",
                "reply",
                "now",
                "overdue",
                Some(2),
            ),
            item(
                "conversations.conversation",
                "c2",
                "reply",
                "today",
                "due_today",
                None,
            ),
            item(
                "conversations.conversation",
                "c3",
                "reply",
                "week",
                "due_on",
                None,
            ),
        ],
        conversations: vec![
            conversation("c1", "First", Some("Rita Costa"), 1, "2026-11-28T10:00:00Z"),
            conversation(
                "c2",
                "Second",
                Some("Pedro Lima"),
                1,
                "2026-11-28T10:00:00Z",
            ),
            conversation("c3", "Third", Some("Ana Reis"), 1, "2026-11-28T10:00:00Z"),
        ],
        ..Fixtures::default()
    })
    .await;
    let run = api.run(&["today"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        run.lines()[0],
        dates::long(&crate::i18n::Messages::new(crate::i18n::Locale::En), today)
    );
    assert!(run.line_with("Rita Costa").trim_start().starts_with("Now"));
    assert!(
        run.line_with("Pedro Lima")
            .trim_start()
            .starts_with("Today")
    );
    assert!(!run.out.contains("Ana Reis"), "{}", run.out);
    let events = &api.queries("/schedule/events")[0];
    assert_eq!(events["from"], dates::iso(today));
    assert_eq!(events["to"], dates::iso(today.succ_opt().unwrap()));
}

#[tokio::test]
async fn an_empty_day_says_nothing_in_each_section() {
    let api = Api::start(Fixtures::default()).await;
    let run = api.run(&["tomorrow"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    for line in [
        "Nothing on the calendar.",
        "No tasks that day.",
        "Nothing needs an answer.",
    ] {
        run.line_with(line);
    }
    let tomorrow = dates::today().succ_opt().unwrap();
    assert_eq!(
        api.queries("/schedule/events")[0]["from"],
        dates::iso(tomorrow)
    );
    let json = api.run(&["--json", "tomorrow"]).await.json();
    assert_eq!(json["events"], json!([]));
    assert_eq!(json["tasks"], json!([]));
    assert_eq!(json["needs_you"], json!([]));
}

#[tokio::test]
async fn the_day_speaks_portuguese() {
    let api = Api::start(a_day()).await;
    let run = api.run(&["--locale", "pt-PT", "day", "2030-03-05"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.lines()[0], "terça-feira, 5 de março");
    for text in [
        "Calendário",
        "Tarefas",
        "Precisa de si",
        "Dia inteiro",
        "Responder",
        "Quando puder",
    ] {
        run.line_with(text);
    }
    assert!(
        run.line_with("Pay the Lumen Studio invoice")
            .ends_with("até 5 mar")
    );
    let empty = Api::start(Fixtures::default()).await;
    let run = empty.run(&["--locale", "pt-PT", "tomorrow"]).await;
    run.line_with("Nada no calendário.");
    run.line_with("Sem tarefas nesse dia.");
}

#[tokio::test]
async fn refusals_come_before_anything_is_sent() {
    let api = Api::start(Fixtures::default()).await;
    let bad = api.run(&["day", "next friday"]).await;
    assert_eq!(bad.code, 2);
    assert!(bad.err.contains("isn't a day"), "{}", bad.err);
    assert!(api.calls.lock().unwrap().is_empty());
    let signed_out = api.run_as(false, &["home"]).await;
    assert_eq!(signed_out.code, 3, "{}", signed_out.err);
    assert!(api.calls.lock().unwrap().is_empty());
}
