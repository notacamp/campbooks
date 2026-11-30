//! A mailbox's whole history against the fake Google: read after the live
//! window, below live sync, resumable, and paused while the disk is full.

use campbooks_kernel::{
    clock::Clock as _,
    tenancy::{Role, WorkspaceId},
};
use chrono::TimeDelta;
use sqlx::PgPool;

use crate::{
    config::ConnectorsConfig,
    domain::history,
    testkit::{Kit, assert_contract, synthetic},
};

/// ana's mailbox with `live` messages inside the 90-day window and `old`
/// before it, connected and its live window read.
async fn mailbox(kit: &Kit, live: usize, old: usize) -> WorkspaceId {
    for n in 0..live {
        kit.google.seed(
            &synthetic(n),
            &["INBOX"],
            kit.clock.now() - TimeDelta::hours(1) - TimeDelta::minutes(i64::try_from(n).unwrap()),
        );
    }
    for n in 0..old {
        kit.google.seed(
            &synthetic(1_000 + n),
            &["INBOX"],
            kit.clock.now() - TimeDelta::days(100) - TimeDelta::minutes(i64::try_from(n).unwrap()),
        );
    }
    let ws = WorkspaceId::new();
    let ana = kit.user("ana");
    kit.join(&ana, ws, Role::Member);
    kit.connect(&ana, ws).await;
    kit.run_jobs().await;
    ws
}

/// Let the import's interval pass, dispatch what is due (the streams first,
/// as the dispatcher does) and run the jobs.
async fn run_history(kit: &Kit) -> usize {
    kit.clock.advance(TimeDelta::minutes(5));
    crate::domain::schedule::dispatch(&kit.state.db, kit.clock.now())
        .await
        .unwrap();
    let started = history::dispatch(&kit.state.db, kit.clock.now())
        .await
        .unwrap();
    kit.run_jobs().await;
    started
}

/// The import's dispatch alone, at the moment the clock shows.
async fn history_only(kit: &Kit) -> usize {
    let started = history::dispatch(&kit.state.db, kit.clock.now())
        .await
        .unwrap();
    kit.run_jobs().await;
    started
}

async fn import(kit: &Kit) -> serde_json::Value {
    sqlx::query_scalar("SELECT to_jsonb(h) FROM connectors.history_imports h")
        .fetch_one(&kit.db)
        .await
        .unwrap()
}

/// The batches of the history, in order.
async fn history_batches(kit: &Kit, ws: WorkspaceId) -> Vec<serde_json::Value> {
    kit.batches(ws)
        .await
        .into_iter()
        .filter(|b| b["history"] == true)
        .collect()
}

fn ids(batches: &[serde_json::Value]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|b| b["changes"].as_array().unwrap().clone())
        .map(|c| {
            c["message"]["provider_message_id"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_mailbox_reads_its_history_after_its_live_window(db: PgPool) {
    let kit = Kit::new(db).await;
    let ws = mailbox(&kit, 20, 120).await;
    // Only the live window so far, and the import waits for its turn.
    assert_eq!(
        kit.batches(ws)
            .await
            .iter()
            .map(|b| b["changes"].as_array().unwrap().len())
            .sum::<usize>(),
        20
    );
    assert_eq!(import(&kit).await["state"], "pending");

    // Three pages of fifty cover the 120 older messages: one run (six pages).
    run_history(&kit).await;
    let batches = history_batches(&kit, ws).await;
    for batch in &batches {
        assert_contract("message-change-batch.v1.schema.json", batch);
        // The history is read by a backfill's rules: never mirrored.
        assert_eq!(batch["backfill"], true);
    }
    let read = ids(&batches);
    assert_eq!(read.len(), 120, "every older message");
    let unique: std::collections::HashSet<_> = read.iter().collect();
    assert_eq!(unique.len(), 120, "none twice, none of the live window");
    let row = import(&kit).await;
    assert_eq!(row["state"], "done");
    assert_eq!(row["messages_read"], 120);
    assert!(row["oldest_at"].is_string() && row["finished_at"].is_string());

    // The history is indexed, so a resync or a label change finds it.
    let indexed: i64 = sqlx::query_scalar("SELECT count(*) FROM connectors.messages")
        .fetch_one(&kit.db)
        .await
        .unwrap();
    assert_eq!(indexed, 140);
    // The raw bytes of the history are not kept; the live window's are.
    let live = &kit.batches(ws).await[0]["changes"][0]["message"];
    assert!(live["raw"].is_object());
    let old = &batches[0]["changes"][0]["message"];
    assert!(old["raw"].is_null(), "{old}");
    assert!(old["text"].is_object());

    // Done is done: nothing more is dispatched.
    assert_eq!(run_history(&kit).await, 0);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_import_is_resumable_and_reads_a_page_per_run_when_told(db: PgPool) {
    let mut config = ConnectorsConfig::default();
    config.zoho.requests_per_minute = 1_000_000;
    config.imap.enabled = false;
    config.history.pages_per_run = Some("1".to_owned());
    let kit = Kit::with_config(db, config).await;
    let ws = mailbox(&kit, 5, 130).await;

    // A page lists fifty ids, the newest five of them already held.
    run_history(&kit).await;
    assert_eq!(ids(&history_batches(&kit, ws).await).len(), 45);
    let row = import(&kit).await;
    assert_eq!(row["state"], "running");
    assert!(row["position"]["page_token"].is_string());

    // The import is a row, not a process: whatever restarts, the next run
    // reads on from the position.
    run_history(&kit).await;
    assert_eq!(ids(&history_batches(&kit, ws).await).len(), 95);
    run_history(&kit).await;
    let read = ids(&history_batches(&kit, ws).await);
    assert_eq!(read.len(), 130);
    assert_eq!(
        read.iter().collect::<std::collections::HashSet<_>>().len(),
        130
    );
    assert_eq!(import(&kit).await["state"], "done");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn an_existing_connection_is_read_once_and_skips_what_it_holds(db: PgPool) {
    let kit = Kit::new(db).await;
    let ws = mailbox(&kit, 10, 60).await;
    run_history(&kit).await;
    assert_eq!(import(&kit).await["state"], "done");
    // Reset, as the migration does for a connection made before: it reads
    // again, and everything is held already.
    sqlx::query(
        "UPDATE connectors.history_imports
            SET state = 'pending', finished_at = NULL, position = '{}', due_at = now()",
    )
    .execute(&kit.db)
    .await
    .unwrap();
    let before = history_batches(&kit, ws).await.len();
    run_history(&kit).await;
    assert_eq!(history_batches(&kit, ws).await.len(), before, "nothing new");
    assert_eq!(import(&kit).await["state"], "done");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn live_sync_goes_first(db: PgPool) {
    let kit = Kit::new(db).await;
    let ws = mailbox(&kit, 5, 60).await;
    // The stream is due for its live run: the import leaves it.
    sqlx::query("UPDATE connectors.sync_due SET due_at = $1")
        .bind(kit.clock.now() - TimeDelta::seconds(1))
        .execute(&kit.db)
        .await
        .unwrap();
    kit.clock.advance(TimeDelta::minutes(5));
    sqlx::query("UPDATE connectors.sync_due SET due_at = $1")
        .bind(kit.clock.now() - TimeDelta::seconds(1))
        .execute(&kit.db)
        .await
        .unwrap();
    history::dispatch(&kit.state.db, kit.clock.now())
        .await
        .unwrap();
    kit.run_jobs().await;
    assert!(history_batches(&kit, ws).await.is_empty());
    assert_eq!(import(&kit).await["state"], "pending");
    // Live sync runs, then the import has its turn.
    crate::domain::schedule::dispatch(&kit.state.db, kit.clock.now())
        .await
        .unwrap();
    kit.run_jobs().await;
    run_history(&kit).await;
    assert_eq!(ids(&history_batches(&kit, ws).await).len(), 60);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_import_waits_for_the_stream_to_read_its_live_window(db: PgPool) {
    let kit = Kit::new(db).await;
    let ws = mailbox(&kit, 5, 20).await;
    // The stream is back in a pass over its live window (a resync).
    sqlx::query("UPDATE connectors.streams SET phase = 'resync'")
        .execute(&kit.db)
        .await
        .unwrap();
    kit.clock.advance(TimeDelta::minutes(5));
    history_only(&kit).await;
    assert!(history_batches(&kit, ws).await.is_empty());
    assert_eq!(import(&kit).await["state"], "pending");
    sqlx::query("UPDATE connectors.streams SET phase = 'incremental'")
        .execute(&kit.db)
        .await
        .unwrap();
    run_history(&kit).await;
    kit.clock.advance(TimeDelta::minutes(15));
    run_history(&kit).await;
    assert_eq!(ids(&history_batches(&kit, ws).await).len(), 20);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_nearly_full_disk_pauses_the_import_and_space_returning_resumes_it(db: PgPool) {
    let dir = std::env::temp_dir().join(format!("campbooks-history-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = ConnectorsConfig::default();
    config.zoho.requests_per_minute = 1_000_000;
    config.imap.enabled = false;
    // No disk has this much free: the guard says the disk is nearly full.
    config.history.min_free_gib = Some("100000".to_owned());
    config.history.free_space_paths = Some(dir.display().to_string());
    let kit = Kit::with_config(db, config).await;
    let ws = mailbox(&kit, 5, 60).await;

    run_history(&kit).await;
    let row = import(&kit).await;
    assert_eq!(
        (row["state"].as_str(), row["paused_reason"].as_str()),
        (Some("paused"), Some("low_disk"))
    );
    assert!(
        history_batches(&kit, ws).await.is_empty(),
        "nothing is read"
    );
    assert_eq!(row["messages_read"], 0);
    // The member's view says why.
    let mut conn = kit.db.acquire().await.unwrap();
    let stream: crate::domain::model::StreamId =
        sqlx::query_scalar("SELECT stream_id FROM connectors.history_imports")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let view = history::load(&mut conn, stream)
        .await
        .unwrap()
        .unwrap()
        .view();
    assert_eq!(view.state, history::State::Paused);
    assert_eq!(view.paused_for, Some(history::PausedFor::LowDisk));
    drop(conn);

    // The directory the guard watches can no longer be read (as when a
    // volume is swapped for a bigger one): no pause, and the import goes on.
    std::fs::remove_dir(&dir).unwrap();
    run_history(&kit).await;
    assert_eq!(import(&kit).await["state"], "done");
    assert_eq!(ids(&history_batches(&kit, ws).await).len(), 60);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn history_can_be_turned_off(db: PgPool) {
    let mut config = ConnectorsConfig::default();
    config.zoho.requests_per_minute = 1_000_000;
    config.imap.enabled = false;
    config.history.enabled = Some("false".to_owned());
    let kit = Kit::with_config(db, config).await;
    let ws = mailbox(&kit, 5, 60).await;
    run_history(&kit).await;
    assert!(history_batches(&kit, ws).await.is_empty());
    assert_eq!(import(&kit).await["state"], "pending");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn days_limit_how_far_back_it_reads(db: PgPool) {
    let mut config = ConnectorsConfig::default();
    config.zoho.requests_per_minute = 1_000_000;
    config.imap.enabled = false;
    config.history.days = Some("150".to_owned());
    let kit = Kit::with_config(db, config).await;
    let ws = mailbox(&kit, 5, 0).await;
    // 30 messages 120 days old, 30 messages 300 days old.
    for n in 0..30 {
        kit.google.seed(
            &synthetic(2_000 + n),
            &["INBOX"],
            kit.clock.now() - TimeDelta::days(120),
        );
        kit.google.seed(
            &synthetic(3_000 + n),
            &["INBOX"],
            kit.clock.now() - TimeDelta::days(300),
        );
    }
    run_history(&kit).await;
    assert_eq!(ids(&history_batches(&kit, ws).await).len(), 30);
    assert_eq!(import(&kit).await["state"], "done");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_provider_that_throttles_backs_the_import_off_without_touching_live_health(db: PgPool) {
    let kit = Kit::new(db).await;
    let ws = mailbox(&kit, 5, 60).await;
    // The live run has had its turn; the next provider call is the import's.
    kit.tick(TimeDelta::minutes(5)).await;
    kit.google.rate_limit_next(600);
    history_only(&kit).await;
    let row = import(&kit).await;
    assert_eq!(row["failures"], 1);
    assert!(history_batches(&kit, ws).await.is_empty());
    // The connection's own health is the live sync's to say.
    let health: String = sqlx::query_scalar("SELECT health FROM connectors.connections")
        .fetch_one(&kit.db)
        .await
        .unwrap();
    assert_eq!(health, "ok");
    // Backed off: the next dispatch finds nothing due for a while.
    assert_eq!(
        history::dispatch(&kit.state.db, kit.clock.now() + TimeDelta::seconds(30))
            .await
            .unwrap(),
        0
    );
    // Later it reads on.
    kit.clock.advance(TimeDelta::hours(2));
    run_history(&kit).await;
    assert_eq!(import(&kit).await["state"], "done");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_zoho_mailbox_reads_every_folder_of_its_history(db: PgPool) {
    use crate::testkit_zoho::{CLIENTS, INBOX};
    let kit = Kit::new(db).await;
    let at = |days: i64| kit.clock.now() - TimeDelta::days(days);
    for n in 0..3 {
        kit.zoho.deliver(&synthetic(n), INBOX, false, at(1));
    }
    for n in 0..120 {
        kit.zoho.deliver(
            &synthetic(1_000 + n),
            INBOX,
            true,
            at(100) - TimeDelta::minutes(i64::try_from(n).unwrap()),
        );
    }
    for n in 0..15 {
        kit.zoho
            .deliver(&synthetic(2_000 + n), CLIENTS, true, at(400));
    }
    let ws = WorkspaceId::new();
    let sam = kit.user("sam");
    kit.join(&sam, ws, Role::Member);
    kit.connect_zoho(&sam, ws).await;
    kit.run_jobs().await;
    // A run reads six pages: the inbox takes three, each of the folders the
    // import walks (Sent, Spam, Trash) one.
    run_history(&kit).await;
    assert_eq!(import(&kit).await["state"], "running");
    run_history(&kit).await;

    let batches = history_batches(&kit, ws).await;
    for batch in &batches {
        assert_contract("message-change-batch.v1.schema.json", batch);
    }
    let read = ids(&batches);
    assert_eq!(read.len(), 135, "the inbox's and the folder's older mail");
    assert_eq!(
        read.iter().collect::<std::collections::HashSet<_>>().len(),
        135
    );
    let states: Vec<(String, i64)> = sqlx::query_as(
        "SELECT state, messages_read FROM connectors.history_imports ORDER BY messages_read DESC",
    )
    .fetch_all(&kit.db)
    .await
    .unwrap();
    assert_eq!(states, [("done".to_owned(), 135)]);
    let old = &batches[0]["changes"][0]["message"];
    assert!(old["raw"].is_null() && old["text"].is_object());
}
