//! What a conversation needs, end to end over `fixtures/needs.json`.

use axum::http::StatusCode;
use campbooks_kernel::{db::BeginFor, tenancy::WorkspaceId};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    ConversationsDeps, dev,
    model::{InboxId, InboxRole},
    testkit::{Kit, contract, fixture, sorting_deps},
};

/// Sam's inbox holding `fixtures/needs.json`.
async fn sams_needs(kit: &Kit) -> (WorkspaceId, InboxId, String) {
    let workspace = WorkspaceId::new();
    let (token, sam) = kit.member("sam", workspace);
    let inbox = kit
        .inbox(workspace, "sam@example.com", &[(sam, InboxRole::Manager)])
        .await;
    kit.ingest(workspace, inbox, "needs").await;
    (workspace, inbox, token)
}

async fn summary(kit: &Kit, token: &str, workspace: WorkspaceId, provider_id: &str) -> Value {
    let id = kit.conversation_of(provider_id).await;
    let list = kit
        .get(
            token,
            &format!("/api/v1/w/{workspace}/conversations?ids={id}"),
        )
        .await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.json);
    list.json["conversations"][0].clone()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_model_raises_one_need_per_conversation(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, _, sam) = sams_needs(&kit).await;

    // A person's question: a reply, with no due date until one is
    // extracted, and no quote (the model gives its answers, not a sentence).
    let marta = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(marta["need"]["reason"], "reply");
    assert_eq!(marta["need"]["trust"], "sure");
    assert_eq!(marta["need"]["basis"], "model");
    assert_eq!(marta["need"]["due_on"], Value::Null);
    assert_eq!(marta["need"]["rule"], "model.decide");
    assert_eq!(marta["need"]["quote"], Value::Null);

    let pedro = summary(&kit, &sam, workspace, "needs-2").await;
    assert_eq!(pedro["need"]["reason"], "do");

    // An invoice from a service, sorted to Receipts, asking for a payment
    // still owed: pay, as a question (Campbooks cannot see the bank).
    let bill = summary(&kit, &sam, workspace, "needs-3").await;
    assert_eq!(bill["stream"], "receipts");
    assert_eq!(bill["need"]["reason"], "pay");
    assert_eq!(bill["need"]["trust"], "check");
    assert_eq!(bill["need"]["question"], "money");

    let phish = summary(&kit, &sam, workspace, "needs-4").await;
    assert_eq!(phish["need"]["reason"], "review");
    assert_eq!(phish["need"]["question"], "suspicious");

    let jonas = summary(&kit, &sam, workspace, "needs-5").await;
    assert_eq!(jonas["need"]["reason"], "reply");

    // Every answer accepted: only Pay is a question.
    let events = kit.events("conversations.need_changed").await;
    assert_eq!(events.len(), 5, "{events:?}");
    for event in &events {
        let want = if event["need"]["reason"] == "pay" {
            "check"
        } else {
            "sure"
        };
        assert_eq!(event["need"]["trust"], want, "{event}");
    }

    // The facts Home bands needs by (campbooks-cloud#358): the warning says
    // so, and whether a person sent the mail comes from its headers.
    let event_of = |id: &str| {
        events
            .iter()
            .find(|e| e["conversation"] == id)
            .cloned()
            .unwrap()
    };
    let phish = event_of(&kit.conversation_of("needs-4").await);
    assert_eq!(phish["need"]["warning"], true, "{phish}");
    let marta = event_of(&kit.conversation_of("needs-1").await);
    assert_eq!(marta["need"].get("warning"), None, "{marta}");
    assert_eq!(marta["need"]["from_person"], true, "{marta}");
    let bill = event_of(&kit.conversation_of("needs-3").await);
    assert_eq!(bill["need"]["from_person"], false, "{bill}");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn is_it_paid(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-3").await;
    let base = format!("/api/v1/w/{workspace}/conversations/{id}/need");
    let seen = kit.message_of("needs-3").await;
    let answer = |outcome: &str| Some(json!({"outcome": outcome, "message_id": seen}));

    // Still to pay: a Pay need Campbooks stands behind, and a correction
    // confirming the money answer.
    let to_pay = kit
        .post(&sam, &format!("{base}/resolve"), answer("still_to_pay"))
        .await;
    assert_eq!(to_pay.status, StatusCode::OK, "{:?}", to_pay.json);
    assert_eq!(to_pay.json["need"]["reason"], "pay");
    assert_eq!(to_pay.json["need"]["trust"], "sure");
    assert_eq!(to_pay.json["need"]["basis"], "member");
    let (question, from, to): (String, String, String) =
        sqlx::query_as("SELECT question, from_value, to_value FROM conversations.corrections")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(
        (question.as_str(), from.as_str(), to.as_str()),
        ("money", "owed", "owed")
    );
    // Said twice: nothing changes, and nothing more is stored.
    let again = kit
        .post(&sam, &format!("{base}/resolve"), answer("still_to_pay"))
        .await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.json);
    assert_eq!(again.json["need"]["trust"], "sure");

    // Then paid: cleared as done, nothing more stored.
    let paid = kit
        .post(&sam, &format!("{base}/resolve"), answer("already_paid"))
        .await;
    assert_eq!(paid.status, StatusCode::OK, "{:?}", paid.json);
    assert_eq!(paid.json["need"], Value::Null);
    let last = kit.events("conversations.need_changed").await;
    assert_eq!(last.last().unwrap()["cleared_because"], "done");
    let corrections: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations.corrections")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(corrections, 1);

    // Undo brings back the bill the member said is still to pay, with its
    // correction; undoing that too brings back the question.
    let back = kit.post(&sam, &format!("{base}/reopen"), None).await;
    assert_eq!(back.status, StatusCode::OK, "{:?}", back.json);
    assert_eq!(back.json["need"]["reason"], "pay");
    assert_eq!(back.json["need"]["trust"], "sure");
    let question = kit.post(&sam, &format!("{base}/reopen"), None).await;
    assert_eq!(question.json["need"]["trust"], "check");
    let withdrawn: bool =
        sqlx::query_scalar("SELECT withdrawn_at IS NOT NULL FROM conversations.corrections")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(withdrawn);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn not_needed_on_a_bill_says_nothing_is_owed(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-3").await;
    kit.post(
        &sam,
        &format!("/api/v1/w/{workspace}/conversations/{id}/need/resolve"),
        Some(json!({"outcome": "not_needed", "message_id": kit.message_of("needs-3").await})),
    )
    .await;
    let (question, from, to): (String, String, String) =
        sqlx::query_as("SELECT question, from_value, to_value FROM conversations.corrections")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(
        (question.as_str(), from.as_str(), to.as_str()),
        ("money", "owed", "not_owed")
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn only_a_bill_is_paid(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-1").await;
    for outcome in ["already_paid", "still_to_pay"] {
        let refused = kit
            .post(
                &sam,
                &format!("/api/v1/w/{workspace}/conversations/{id}/need/resolve"),
                Some(json!({"outcome": outcome, "message_id": kit.message_of("needs-1").await})),
            )
            .await;
        assert_eq!(refused.status, StatusCode::CONFLICT, "{outcome}");
        assert_eq!(refused.json["code"], "not_a_payment");
    }
    let marta = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(marta["need"]["reason"], "reply");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn need_events_follow_the_contract_and_hold_no_personal_data(db: PgPool) {
    let (schemas, index) = contract("conversations.need_changed.v1.schema.json");
    let kit = Kit::new(db).await;
    let (workspace, inbox, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-3").await;
    let base = format!("/api/v1/w/{workspace}/conversations/{id}/need");
    kit.post(
        &sam,
        &format!("{base}/resolve"),
        Some(json!({"outcome": "done", "message_id": kit.message_of("needs-3").await})),
    )
    .await;
    kit.ingest(workspace, inbox, "needs-replied").await;
    let events = kit.events("conversations.need_changed").await;
    assert!(events.len() >= 7, "{events:?}");
    for event in &events {
        if let Err(error) = schemas.validate(event, index) {
            panic!("{event} breaks the contract: {error}");
        }
        let text = event.to_string();
        for personal in [
            "Marta",
            "marta@",
            "Pedro",
            "walkthrough",
            "INV-2041",
            "Jonas",
        ] {
            assert!(!text.contains(personal), "{personal} in {text}");
        }
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn done_and_undo(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-2").await;
    let base = format!("/api/v1/w/{workspace}/conversations/{id}/need");

    let done = kit
        .post(
            &sam,
            &format!("{base}/resolve"),
            Some(json!({"outcome": "done", "message_id": kit.message_of("needs-2").await})),
        )
        .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.json);
    assert_eq!(done.json["need"], Value::Null);
    let cleared = kit.events("conversations.need_changed").await;
    let last = cleared.last().unwrap();
    assert_eq!(last["need"], Value::Null);
    assert_eq!(last["cleared_because"], "done");
    assert!(last["cleared_by"].is_string());

    let again = kit
        .post(
            &sam,
            &format!("{base}/resolve"),
            Some(json!({"outcome": "done", "message_id": kit.message_of("needs-2").await})),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.json["code"], "no_open_need");

    let back = kit.post(&sam, &format!("{base}/reopen"), None).await;
    assert_eq!(back.status, StatusCode::OK, "{:?}", back.json);
    assert_eq!(back.json["need"]["reason"], "do");
    let nothing = kit.post(&sam, &format!("{base}/reopen"), None).await;
    assert_eq!(nothing.status, StatusCode::CONFLICT);
    assert_eq!(nothing.json["code"], "nothing_to_reopen");
    let revisions: Vec<i64> = kit
        .events("conversations.need_changed")
        .await
        .iter()
        .filter(|e| e["conversation"] == id.as_str())
        .map(|e| e["revision"].as_i64().unwrap())
        .collect();
    assert_eq!(revisions, [1, 2, 3]);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn not_needed_teaches_and_undo_withdraws_it(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-5").await;
    let base = format!("/api/v1/w/{workspace}/conversations/{id}/need");

    kit.post(
        &sam,
        &format!("{base}/resolve"),
        Some(json!({"outcome": "not_needed", "message_id": kit.message_of("needs-5").await})),
    )
    .await;
    let (question, from, to, source, withdrawn): (String, String, String, String, bool) =
        sqlx::query_as(
            "SELECT question, from_value, to_value, overridden_source, withdrawn_at IS NOT NULL
               FROM conversations.corrections",
        )
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(
        (
            question.as_str(),
            from.as_str(),
            to.as_str(),
            source.as_str(),
            withdrawn
        ),
        ("needs_reply", "true", "false", "model", false)
    );
    let last = kit.events("conversations.need_changed").await;
    assert_eq!(last.last().unwrap()["cleared_because"], "not_needed");

    kit.post(&sam, &format!("{base}/reopen"), None).await;
    let withdrawn: bool =
        sqlx::query_scalar("SELECT withdrawn_at IS NOT NULL FROM conversations.corrections")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(withdrawn);
}

/// A verdict an AI agent (or the assistant) gives for Sam changes the need
/// but files no correction: the labelled examples are Sam's own
/// (campbooks-cloud#426). Undo still brings the need back.
#[sqlx::test(migrations = "../../../migrations")]
async fn an_invoked_verdict_teaches_nothing(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-5").await;
    let resolve = json!({"conversation_id": id, "outcome": "not_needed",
        "message_id": kit.message_of("needs-5").await});
    let by_agent = kit
        .as_agent(
            "sam",
            workspace,
            ("conversations.resolve_need", resolve.clone()),
        )
        .await
        .unwrap();
    assert_eq!(by_agent.body["need"], Value::Null, "{}", by_agent.body);
    let corrections: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations.corrections")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(corrections, 0, "an agent's answer is no label");
    let back = kit
        .as_agent(
            "sam",
            workspace,
            ("conversations.reopen_need", json!({"conversation_id": id})),
        )
        .await
        .unwrap();
    assert!(back.body["need"].is_object(), "{}", back.body);
    // The assistant's, the same; Sam's own then teaches.
    kit.as_assistant(
        "sam",
        workspace,
        ("conversations.resolve_need", resolve),
        false,
    )
    .await
    .unwrap();
    let corrections: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations.corrections")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(corrections, 0, "the assistant's answer is no label either");
    let base = format!("/api/v1/w/{workspace}/conversations/{id}/need");
    kit.post(&sam, &format!("{base}/reopen"), None).await;
    let own = kit
        .post(
            &sam,
            &format!("{base}/resolve"),
            Some(json!({"outcome": "not_needed", "message_id": kit.message_of("needs-5").await})),
        )
        .await;
    assert_eq!(own.status, StatusCode::OK, "{:?}", own.json);
    let corrections: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations.corrections")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(corrections, 1);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn it_is_safe_corrects_the_warning(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-4").await;
    let safe = kit
        .post(
            &sam,
            &format!("/api/v1/w/{workspace}/conversations/{id}/need/resolve"),
            Some(json!({"outcome": "not_needed", "message_id": kit.message_of("needs-4").await})),
        )
        .await;
    assert_eq!(safe.json["need"], Value::Null);
    let (question, to): (String, String) =
        sqlx::query_as("SELECT question, to_value FROM conversations.corrections")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!((question.as_str(), to.as_str()), ("suspicious", "false"));
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_reply_from_another_client_clears_it(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, inbox, sam) = sams_needs(&kit).await;
    kit.ingest(workspace, inbox, "needs-replied").await;
    let jonas = summary(&kit, &sam, workspace, "needs-5").await;
    assert_eq!(jonas["need"], Value::Null);
    let events = kit.events("conversations.need_changed").await;
    assert_eq!(events.last().unwrap()["cleared_because"], "replied");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn archiving_keeps_bills_and_clears_replies(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    for (provider_id, kept) in [("needs-3", true), ("needs-2", true), ("needs-1", false)] {
        let id = kit.conversation_of(provider_id).await;
        let archived = kit
            .post(
                &sam,
                &format!("/api/v1/w/{workspace}/conversations/{id}/archive"),
                None,
            )
            .await;
        assert_eq!(archived.json["archived"], true);
        assert_eq!(!archived.json["need"].is_null(), kept, "{provider_id}");
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn done_in_a_shared_inbox_clears_it_for_everyone(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, inbox, sam) = sams_needs(&kit).await;
    let (leo, leo_id) = kit.member("leo", workspace);
    kit.add_to_inbox(inbox, leo_id, InboxRole::Sender).await;
    let id = kit.conversation_of("needs-1").await;
    kit.post(
        &sam,
        &format!("/api/v1/w/{workspace}/conversations/{id}/need/resolve"),
        Some(json!({"outcome": "done", "message_id": kit.message_of("needs-1").await})),
    )
    .await;
    let seen_by_leo = summary(&kit, &leo, workspace, "needs-1").await;
    assert_eq!(seen_by_leo["need"], Value::Null);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn readers_and_strangers_cannot_resolve(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, inbox, _) = sams_needs(&kit).await;
    let (ana, ana_id) = kit.member("ana", workspace);
    kit.add_to_inbox(inbox, ana_id, InboxRole::Reader).await;
    let (eve, _) = kit.member("eve", workspace);
    let id = kit.conversation_of("needs-1").await;
    let uri = format!("/api/v1/w/{workspace}/conversations/{id}/need/resolve");
    let body = Some(json!({"outcome": "done", "message_id": kit.message_of("needs-1").await}));
    let denied = kit.post(&ana, &uri, body.clone()).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(denied.json["code"], "inbox_read_only");
    assert_eq!(
        kit.post(&eve, &uri, body).await.status,
        StatusCode::NOT_FOUND
    );
    let bad = kit
        .post(
            &ana,
            &uri,
            Some(json!({"outcome": "later", "message_id": kit.message_of("needs-1").await})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn old_mail_raises_nothing(db: PgPool) {
    let mut deps: ConversationsDeps = sorting_deps();
    deps.config.needs_window_days = crate::DEFAULT_NEEDS_WINDOW_DAYS;
    let kit = Kit::with_deps(db, deps).await;
    let workspace = WorkspaceId::new();
    let (_, sam) = kit.member("sam", workspace);
    let inbox = kit
        .inbox(workspace, "sam@example.com", &[(sam, InboxRole::Manager)])
        .await;
    // The same mail, sent six years ago: a first sync of an old mailbox.
    let old: Value = serde_json::from_str(&fixture("needs").replace("\"2026-", "\"2020-")).unwrap();
    let batch = dev::record(&kit.state, workspace, inbox, &old)
        .await
        .unwrap();
    dev::submit(&kit.state, workspace, &batch).await.unwrap();
    kit.run_jobs().await;
    assert!(kit.events("conversations.need_changed").await.is_empty());
}

#[sqlx::test(migrations = "../../../migrations")]
async fn listing_by_ids_leaves_out_what_you_cannot_see(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let (eve, _) = kit.member("eve", workspace);
    let ids = [
        kit.conversation_of("needs-1").await,
        kit.conversation_of("needs-2").await,
    ];
    let uri = format!("/api/v1/w/{workspace}/conversations?ids={}", ids.join(","));
    let list = kit.get(&sam, &uri).await;
    assert_eq!(list.json["conversations"].as_array().unwrap().len(), 2);
    let none = kit.get(&eve, &uri).await;
    assert_eq!(none.json["conversations"].as_array().unwrap().len(), 0);
    let too_many = vec![ids[0].clone(); 101].join(",");
    let bad = kit
        .get(
            &sam,
            &format!("/api/v1/w/{workspace}/conversations?ids={too_many}"),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.json["code"], "invalid_ids");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn acting_on_a_need_that_changed_records_nothing(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let id = kit.conversation_of("needs-1").await;
    // The member saw the need of another (older) message.
    let stale = kit
        .post(
            &sam,
            &format!("/api/v1/w/{workspace}/conversations/{id}/need/resolve"),
            Some(json!({"outcome": "not_needed", "message_id": kit.message_of("needs-2").await})),
        )
        .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.json["code"], "need_changed");
    let corrections: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations.corrections")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(corrections, 0);
    let marta = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(marta["need"]["reason"], "reply");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_sender_writing_again_is_announced_even_without_a_new_need(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, inbox, _) = sams_needs(&kit).await;
    let before = kit.events("conversations.need_changed").await.len();
    kit.ingest(workspace, inbox, "needs-followup").await;
    let events = kit.events("conversations.need_changed").await;
    assert_eq!(events.len(), before + 1, "{events:?}");
    let last = events.last().unwrap();
    // Same need (Pedro's lease), a newer message in the conversation.
    assert_eq!(last["need"]["reason"], "do");
    assert_eq!(last["message"], kit.message_of("needs-2").await.as_str());
    assert_eq!(
        last["latest_message"],
        kit.message_of("needs-7").await.as_str()
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn spam_and_trash_need_nothing(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, inbox, sam) = sams_needs(&kit).await;
    // Pedro writes again about the lease (asking nothing new).
    kit.ingest(workspace, inbox, "needs-followup").await;
    let fixtures: Value = serde_json::from_str(&fixture("needs")).unwrap();
    let changes = fixtures["changes"].as_array().unwrap();
    // His first message, the one the need comes from, goes to the trash;
    // a stranger's question lands in spam inside Marta's conversation.
    let mut pedro = changes[1].clone();
    pedro["message"]["mailbox"] = json!({"in_inbox": false, "in_trash": true});
    let mut spam = changes[4].clone();
    spam["message"]["provider_message_id"] = json!("needs-spam");
    spam["message"]["thread_key"] = json!("thr-walkthrough");
    spam["message"]["rfc_message_id"] = json!("needs-spam@needs.example");
    spam["message"]["sent_at"] = json!("2026-10-12T18:00:00Z");
    spam["message"]["mailbox"] = json!({"in_inbox": false, "in_spam": true});
    let recorded = json!({"changes": [pedro, spam]});
    let batch = dev::record(&kit.state, workspace, inbox, &recorded)
        .await
        .unwrap();
    dev::submit(&kit.state, workspace, &batch).await.unwrap();
    kit.run_jobs().await;

    // The lease's need goes with its message.
    let lease = summary(&kit, &sam, workspace, "needs-2").await;
    assert_eq!(lease["need"], Value::Null, "{lease}");
    let events = kit.events("conversations.need_changed").await;
    let pedro = kit.conversation_of("needs-2").await;
    let last = events
        .iter()
        .rfind(|e| e["conversation"] == pedro.as_str())
        .unwrap();
    assert_eq!(last["cleared_because"], "trashed");
    // Marta's need still comes from her message, not from the spam.
    let marta = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(
        marta["need"]["message_id"],
        kit.message_of("needs-1").await.as_str()
    );
}

/// The provider moves fixture message `index` of `needs.json` to `mailbox`.
async fn moved(kit: &Kit, workspace: WorkspaceId, inbox: InboxId, index: usize, mailbox: Value) {
    let fixtures: Value = serde_json::from_str(&fixture("needs")).unwrap();
    let mut change = fixtures["changes"][index].clone();
    change["message"]["mailbox"] = mailbox;
    let batch = dev::record(&kit.state, workspace, inbox, &json!({"changes": [change]}))
        .await
        .unwrap();
    dev::submit(&kit.state, workspace, &batch).await.unwrap();
    kit.run_jobs().await;
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_message_leaving_spam_raises_its_need_again(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, inbox, sam) = sams_needs(&kit).await;
    let message = kit.message_of("needs-1").await;
    let conversation = kit.conversation_of("needs-1").await;
    let before = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(before["need"]["reason"], "reply");

    moved(
        &kit,
        workspace,
        inbox,
        0,
        json!({"in_inbox": false, "in_spam": true}),
    )
    .await;
    let spam = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(spam["need"], Value::Null, "{spam}");

    // "Not spam" at the provider: back in the inbox.
    moved(&kit, workspace, inbox, 0, json!({"in_inbox": true})).await;
    let back = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(back["need"]["reason"], "reply", "{back}");
    assert_eq!(back["need"]["message_id"], message.as_str());

    let events = kit.events("conversations.need_changed").await;
    let ours: Vec<&Value> = events
        .iter()
        .filter(|e| e["conversation"] == conversation.as_str())
        .collect();
    let cleared: Vec<Option<&str>> = ours.iter().map(|e| e["cleared_because"].as_str()).collect();
    assert_eq!(cleared, [None, Some("trashed"), None]);
    assert!(ours[2]["need"].is_object(), "{:?}", ours[2]);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_trash_round_trip_keeps_a_members_confirmation_and_done(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, inbox, sam) = sams_needs(&kit).await;

    // A confirmed need (the member answered "yes" to Scout's question): the
    // verdict is stored on the need's message. Confirmation is only offered
    // for a question the rules did not settle, so it is set directly.
    let lease = kit.conversation_of("needs-2").await;
    sqlx::query(
        "UPDATE conversations.needs SET verdict = 'confirmed', verdict_message_id = message_id
          WHERE conversation_id = $1::uuid",
    )
    .bind(lease)
    .execute(&db)
    .await
    .unwrap();

    // A need marked Done.
    let bill = kit.conversation_of("needs-3").await;
    let done = kit
        .post(
            &sam,
            &format!("/api/v1/w/{workspace}/conversations/{bill}/need/resolve"),
            Some(json!({"outcome": "done", "message_id": kit.message_of("needs-3").await})),
        )
        .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.json);

    // Both messages go to the trash, then come back.
    for index in [1, 2] {
        moved(
            &kit,
            workspace,
            inbox,
            index,
            json!({"in_inbox": false, "in_trash": true}),
        )
        .await;
    }
    assert_eq!(
        summary(&kit, &sam, workspace, "needs-2").await["need"],
        Value::Null
    );
    for index in [1, 2] {
        moved(&kit, workspace, inbox, index, json!({"in_inbox": true})).await;
    }

    // The confirmed need is open again, still the member's answer.
    let lease = summary(&kit, &sam, workspace, "needs-2").await;
    assert_eq!(lease["need"]["reason"], "do", "{lease}");
    let (basis, trust): (String, String) = sqlx::query_as(
        "SELECT basis, trust FROM conversations.needs
          WHERE conversation_id = $1::uuid AND state = 'open'",
    )
    .bind(kit.conversation_of("needs-2").await)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!((basis.as_str(), trust.as_str()), ("member", "sure"));

    // The one marked Done stays done: the trash did not undo the member.
    let bill = summary(&kit, &sam, workspace, "needs-3").await;
    assert_eq!(bill["need"], Value::Null, "{bill}");
    let cause: String = sqlx::query_scalar(
        "SELECT cleared_because FROM conversations.needs WHERE conversation_id = $1::uuid",
    )
    .bind(kit.conversation_of("needs-3").await)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(cause, "done");
}

/// A refresh of `conversation` as a decide pass runs it, committed.
async fn refreshed(kit: &Kit, workspace: WorkspaceId, conversation: &str) {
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

/// Pending `conversations.refresh_need` jobs.
async fn pending_refreshes(db: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM kernel.jobs
          WHERE kind = 'conversations.refresh_need' AND state = 'pending'",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Run the follow-up jobs now, not in their few seconds.
async fn run_refreshes(kit: &Kit, db: &PgPool) {
    sqlx::query("UPDATE kernel.jobs SET run_at = now() WHERE kind = 'conversations.refresh_need'")
        .execute(db)
        .await
        .unwrap();
    kit.run_jobs().await;
}

async fn needs_stored(db: &PgPool, conversation: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM conversations.needs WHERE conversation_id = $1::uuid")
        .bind(conversation)
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_first_need_is_not_stored_for_a_message_mid_move(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, _) = sams_needs(&kit).await;
    let conversation = kit.conversation_of("needs-1").await;
    let message = kit.message_of("needs-1").await;
    // As if the decide pass had not run yet: no need stored for Marta.
    sqlx::query("DELETE FROM conversations.needs WHERE conversation_id = $1::uuid")
        .bind(&conversation)
        .execute(&db)
        .await
        .unwrap();

    // The provider's move to spam is under way: the message row is updated
    // and not yet committed.
    let mut moving = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query(
        "UPDATE conversations.messages SET in_spam = true, in_inbox = false WHERE id = $1::uuid",
    )
    .bind(&message)
    .execute(&mut *moving)
    .await
    .unwrap();

    // A decide-pass refresh beside it does not wait (a wait could deadlock
    // with a request holding the needs row) and stores nothing.
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        refreshed(&kit, workspace, &conversation),
    )
    .await
    .expect("the refresh never waits on a message");
    assert_eq!(needs_stored(&db, &conversation).await, 0);
    assert_eq!(pending_refreshes(&db).await, 1);

    // The move commits; the follow-up finds a message in spam: still nothing.
    moving.commit().await.unwrap();
    run_refreshes(&kit, &db).await;
    assert_eq!(needs_stored(&db, &conversation).await, 0);
    assert_eq!(pending_refreshes(&db).await, 0);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_skipped_first_need_is_worked_out_by_a_follow_up(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let conversation = kit.conversation_of("needs-1").await;
    let message = kit.message_of("needs-1").await;
    sqlx::query("DELETE FROM conversations.needs WHERE conversation_id = $1::uuid")
        .bind(&conversation)
        .execute(&db)
        .await
        .unwrap();

    // Another writer that never refreshes (a template fill) holds the row.
    let mut writer = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query("UPDATE conversations.messages SET subject_template = '' WHERE id = $1::uuid")
        .bind(&message)
        .execute(&mut *writer)
        .await
        .unwrap();

    // Skipped twice: nothing stored, one follow-up job per deferral (never
    // a unique key, which would drop one made while a job runs).
    refreshed(&kit, workspace, &conversation).await;
    refreshed(&kit, workspace, &conversation).await;
    assert_eq!(needs_stored(&db, &conversation).await, 0);
    assert_eq!(pending_refreshes(&db).await, 2);

    // Still held when the jobs first run: they wait out their lock timeout
    // and retry.
    sqlx::query("UPDATE kernel.jobs SET run_at = now() WHERE kind = 'conversations.refresh_need'")
        .execute(&db)
        .await
        .unwrap();
    let stats = campbooks_kernel::jobs::Worker::new(kit.state.clone())
        .run_until_idle()
        .await;
    assert_eq!(stats.failed, 0, "{stats:?}");
    assert_eq!(needs_stored(&db, &conversation).await, 0);
    assert_eq!(pending_refreshes(&db).await, 2);

    // The writer commits; the follow-up stores the open need.
    writer.commit().await.unwrap();
    run_refreshes(&kit, &db).await;
    assert_eq!(pending_refreshes(&db).await, 0);
    let marta = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(marta["need"]["reason"], "reply", "{marta}");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_first_need_does_not_wait_for_a_conversation_another_writer_locks(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let conversation = kit.conversation_of("needs-1").await;
    sqlx::query("DELETE FROM conversations.needs WHERE conversation_id = $1::uuid")
        .bind(&conversation)
        .execute(&db)
        .await
        .unwrap();

    // An archive (flags) has locked the conversation `FOR UPDATE` and will
    // update its messages next: a share lock on the message taken now, with
    // the needs insert then waiting on the conversation, would be a cycle.
    let mut archiving = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query("SELECT 1 FROM conversations.conversations WHERE id = $1::uuid FOR UPDATE")
        .bind(&conversation)
        .execute(&mut *archiving)
        .await
        .unwrap();

    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        refreshed(&kit, workspace, &conversation),
    )
    .await
    .expect("the refresh never waits on the conversation");
    assert_eq!(needs_stored(&db, &conversation).await, 0);
    assert_eq!(pending_refreshes(&db).await, 1);

    // The writer then updates the message: nothing of ours holds it.
    sqlx::query("UPDATE conversations.messages SET read = true WHERE conversation_id = $1::uuid")
        .bind(&conversation)
        .execute(&mut *archiving)
        .await
        .unwrap();
    archiving.commit().await.unwrap();
    run_refreshes(&kit, &db).await;
    let marta = summary(&kit, &sam, workspace, "needs-1").await;
    assert_eq!(marta["need"]["reason"], "reply", "{marta}");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_follow_up_reads_again_after_the_wait(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, _) = sams_needs(&kit).await;
    let conversation = kit.conversation_of("needs-1").await;
    let message = kit.message_of("needs-1").await;
    sqlx::query("DELETE FROM conversations.needs WHERE conversation_id = $1::uuid")
        .bind(&conversation)
        .execute(&db)
        .await
        .unwrap();

    // A provider archive has updated the message and the conversation and
    // not committed. The first refresh is skipped and defers.
    let mut archiving = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query("UPDATE conversations.messages SET in_inbox = false WHERE id = $1::uuid")
        .bind(&message)
        .execute(&mut *archiving)
        .await
        .unwrap();
    sqlx::query("UPDATE conversations.conversations SET archived_at = now() WHERE id = $1::uuid")
        .bind(&conversation)
        .execute(&mut *archiving)
        .await
        .unwrap();
    refreshed(&kit, workspace, &conversation).await;
    assert_eq!(pending_refreshes(&db).await, 1);

    // The job reads (not archived, no need), then waits for the message.
    sqlx::query("UPDATE kernel.jobs SET run_at = now() WHERE kind = 'conversations.refresh_need'")
        .execute(&db)
        .await
        .unwrap();
    let state = kit.state.clone();
    let job = tokio::spawn(async move {
        campbooks_kernel::jobs::Worker::new(state)
            .run_until_idle()
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    archiving.commit().await.unwrap();
    let stats = job.await.unwrap();
    assert_eq!(stats.failed, 0, "{stats:?}");

    // It worked the need out again once it held the locks: the
    // conversation is archived, so no open Reply need is stored.
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversations.needs WHERE conversation_id = $1::uuid AND state = 'open'",
    )
    .bind(&conversation)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(open, 0, "no open need on an archived conversation");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_follow_up_does_not_overwrite_a_need_stored_while_it_waits(db: PgPool) {
    let kit = Kit::new(db.clone()).await;
    let (workspace, _, _) = sams_needs(&kit).await;
    let conversation = kit.conversation_of("needs-1").await;
    let message = kit.message_of("needs-1").await;
    sqlx::query("DELETE FROM conversations.needs WHERE conversation_id = $1::uuid")
        .bind(&conversation)
        .execute(&db)
        .await
        .unwrap();

    let mut writer = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query("UPDATE conversations.messages SET read = true WHERE id = $1::uuid")
        .bind(&message)
        .execute(&mut *writer)
        .await
        .unwrap();
    refreshed(&kit, workspace, &conversation).await;
    sqlx::query("UPDATE kernel.jobs SET run_at = now() WHERE kind = 'conversations.refresh_need'")
        .execute(&db)
        .await
        .unwrap();
    let state = kit.state.clone();
    let job = tokio::spawn(async move {
        campbooks_kernel::jobs::Worker::new(state)
            .run_until_idle()
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;

    // While the job waits, a member's Done is stored for the message (a
    // need the job's early reads did not see), and the writer commits.
    sqlx::query(
        "INSERT INTO conversations.needs
             (conversation_id, workspace_id, message_id, reason, trust, basis, question, state,
              cleared_because, cleared_at, verdict, verdict_message_id, latest_inbound_id)
         SELECT conversation_id, workspace_id, id, 'reply', 'sure', 'rules', 'needs_reply',
                'cleared', 'done', now(), 'done', id, id
           FROM conversations.messages WHERE id = $1::uuid",
    )
    .bind(&message)
    .execute(&db)
    .await
    .unwrap();
    writer.commit().await.unwrap();
    let stats = job.await.unwrap();
    assert_eq!(stats.failed, 0, "{stats:?}");

    // Read again under the need's row lock, the job keeps the Done.
    let (state, cause): (String, Option<String>) = sqlx::query_as(
        "SELECT state, cleared_because FROM conversations.needs WHERE conversation_id = $1::uuid",
    )
    .bind(&conversation)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), cause.as_deref()),
        ("cleared", Some("done"))
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_member_s_done_does_not_wait_on_a_batch_updating_the_message(db: PgPool) {
    let kit = Kit::new(db).await;
    let (workspace, _, sam) = sams_needs(&kit).await;
    let conversation = kit.conversation_of("needs-2").await;
    let message = kit.message_of("needs-2").await;

    // A sync batch has updated the message row and not committed.
    let mut batch = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query("UPDATE conversations.messages SET read = true WHERE id = $1::uuid")
        .bind(&message)
        .execute(&mut *batch)
        .await
        .unwrap();

    // Done completes without waiting for it (no needs-then-messages lock
    // order against the batch's messages-then-needs).
    let done = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        kit.post(
            &sam,
            &format!("/api/v1/w/{workspace}/conversations/{conversation}/need/resolve"),
            Some(json!({"outcome": "done", "message_id": message})),
        ),
    )
    .await
    .expect("Done never waits on the batch's message lock");
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.json);
    batch.commit().await.unwrap();
    assert_eq!(
        summary(&kit, &sam, workspace, "needs-2").await["need"],
        Value::Null
    );
}

async fn corrections(db: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM conversations.corrections")
        .fetch_one(db)
        .await
        .unwrap()
}

/// campbooks-cloud#275: an undated ask from three weeks ago is asked again,
/// "Still to do?". Yes keeps it as the member's own; Not needed clears it;
/// neither is a correction of the model, which read the mail right.
#[sqlx::test(migrations = "../../../migrations")]
async fn still_needed_answers_store_no_correction(db: PgPool) {
    // Raised under the testkit's wide window, then settled under the
    // shipped one, by a member of the same inbox.
    let kit = Kit::new(db.clone()).await;
    let (workspace, inbox, _) = sams_needs(&kit).await;
    let mut deps = sorting_deps();
    deps.config.needs_window_days = 14;
    let shipped = Kit::with_deps(db.clone(), deps).await;
    let (sam, sam_id) = shipped.member("sam-14", workspace);
    shipped
        .add_to_inbox(inbox, sam_id, InboxRole::Manager)
        .await;
    sqlx::query(
        "UPDATE conversations.messages SET sent_at = now() - interval '21 days'
          WHERE provider_message_id = 'needs-2'",
    )
    .execute(&db)
    .await
    .unwrap();
    let id = shipped.conversation_of("needs-2").await;
    // The clock is due: the scheduler's tick wakes it.
    sqlx::query(
        "UPDATE conversations.need_clocks SET wake_at = now() - interval '1 minute'
          WHERE conversation_id = $1::uuid",
    )
    .bind(&id)
    .execute(&db)
    .await
    .unwrap();
    let mut tx = shipped.state.db.begin().await.unwrap();
    campbooks_kernel::jobs::enqueue(
        &mut tx,
        &crate::features::wake_needs::DispatchNeedClocks,
        campbooks_kernel::jobs::EnqueueOptions::default(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    shipped.run_jobs().await;

    let pedro = summary(&shipped, &sam, workspace, "needs-2").await;
    assert_eq!(pedro["need"]["reason"], "review");
    assert_eq!(pedro["need"]["trust"], "check");
    assert_eq!(pedro["need"]["question"], "still_to_do");
    let seen = shipped.message_of("needs-2").await;
    let base = format!("/api/v1/w/{workspace}/conversations/{id}/need");
    // Yes: still to do, the member's own.
    let yes = shipped
        .post(
            &sam,
            &format!("{base}/confirm"),
            Some(json!({"message_id": seen})),
        )
        .await;
    assert_eq!(yes.status, StatusCode::OK, "{:?}", yes.json);
    assert_eq!(yes.json["need"]["reason"], "do");
    assert_eq!(yes.json["need"]["trust"], "sure");
    assert_eq!(yes.json["need"]["basis"], "member");
    assert_eq!(corrections(&db).await, 0);

    // Undo: the question again.
    let back = shipped.post(&sam, &format!("{base}/reopen"), None).await;
    assert_eq!(back.status, StatusCode::OK, "{:?}", back.json);
    assert_eq!(back.json["need"]["question"], "still_to_do");

    // No longer needed: cleared, and nothing learned from it.
    let no = shipped
        .post(
            &sam,
            &format!("{base}/resolve"),
            Some(json!({"outcome": "not_needed", "message_id": seen})),
        )
        .await;
    assert_eq!(no.status, StatusCode::OK, "{:?}", no.json);
    assert_eq!(no.json["need"], Value::Null);
    assert_eq!(corrections(&db).await, 0);
    let last = shipped.events("conversations.need_changed").await;
    assert_eq!(last.last().unwrap()["cleared_because"], "not_needed");
}
