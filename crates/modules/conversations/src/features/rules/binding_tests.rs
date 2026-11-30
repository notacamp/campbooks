//! Rules bound to the member who taught them (campbooks-cloud#242): a rule
//! planted or changed with SQL as the runtime role changes nothing, and asks
//! the provider for nothing; what members teach still acts.

use std::sync::Arc;

use axum::http::StatusCode;
use campbooks_kernel::{
    db::BeginFor as _,
    jobs,
    operations::{InvokeError, Output},
    tenancy::WorkspaceId,
};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Uuid};

use super::tests::{
    ActsWithoutAsking, GITHUB, as_shown, from_corrections, kit, move_github, sams_notifications,
};
use crate::{
    domain::rule_runs::RunBatch,
    features::apply_rule::ApplyRules,
    model::{InboxId, InboxRole, RuleRunId},
    testkit::{Kit, notifications},
};

/// Every action a rule may ask the provider for, as `changes_requested`
/// names them.
async fn requested(kit: &Kit) -> Vec<String> {
    kit.events("conversations.changes_requested")
        .await
        .iter()
        .filter_map(|e| {
            e["items"][0]["change"]["kind"]
                .as_str()
                .map(ToOwned::to_owned)
        })
        .collect()
}

/// `(in_trash, in_spam, in_inbox, read)` of message `provider_message_id`.
async fn flags(kit: &Kit, provider_message_id: &str) -> (bool, bool, bool, bool) {
    sqlx::query_as(
        "SELECT in_trash, in_spam, in_inbox, read FROM conversations.messages
          WHERE provider_message_id = $1",
    )
    .bind(provider_message_id)
    .fetch_one(&kit.db)
    .await
    .unwrap()
}

/// Run `sql` on rule `id` as the runtime role in `workspace`: what an
/// attacker with SQL inside the workspace can do.
async fn as_runtime_role(kit: &Kit, workspace: WorkspaceId, sql: &str, id: Uuid) {
    let mut tx = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Sam's rule archiving what GitHub sends, created through the API.
async fn archive_github(kit: &Kit, sam: &str, workspace: WorkspaceId, inbox: InboxId) -> Uuid {
    let created = kit
        .post(
            sam,
            &format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules"),
            Some(json!({
                "conditions": [{"field": "sender_address", "value": GITHUB}],
                "actions": [{"action": "archive"}],
                "apply_to_existing": false,
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json);
    assert_eq!(created.json["rule"]["needs_confirmation"], false);
    created.json["rule"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// Plant an active rule with SQL: `conditions` → `actions`, taught by
/// `author`, with `mac` (or none).
async fn plant(
    kit: &Kit,
    workspace: WorkspaceId,
    inbox: InboxId,
    author: Uuid,
    parts: (Value, Value),
    mac: Option<Vec<u8>>,
) -> Uuid {
    let id = Uuid::now_v7();
    let mut tx = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query(
        "INSERT INTO conversations.rules
             (id, workspace_id, inbox_id, teaching_id, conditions, actions, specificity,
              origin, state, taught_by, confirmed_at, mac)
         VALUES ($1, $2, $3, $4, $5, $6, 2, 'action', 'active', $7, now(), $8)",
    )
    .bind(id)
    .bind(workspace.as_uuid())
    .bind(inbox.as_uuid())
    .bind(Uuid::now_v7())
    .bind(parts.0)
    .bind(parts.1)
    .bind(author)
    .bind(mac)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

fn from_github(actions: Value) -> (Value, Value) {
    (
        json!([{"field": "sender_address", "value": GITHUB}]),
        actions,
    )
}

/// A planted rule run by a planted `apply_rule` job: its run row and batch.
async fn plant_run(kit: &Kit, workspace: WorkspaceId, rule: Uuid) {
    let run = RuleRunId::new();
    let mut tx = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query(
        "INSERT INTO conversations.rule_runs (id, workspace_id, rule_id, kind, state, counted)
         VALUES ($1, $2, $3, 'apply', 'running', true)",
    )
    .bind(run.as_uuid())
    .bind(workspace.as_uuid())
    .bind(rule)
    .execute(&mut *tx)
    .await
    .unwrap();
    let batch = RunBatch {
        run,
        after: None,
        counting: false,
        newest: None,
    };
    jobs::enqueue_to::<ApplyRules>(&mut tx, &batch, batch.options(&workspace.to_string()))
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_rule_planted_with_sql_changes_nothing_at_the_provider(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, sam_id) = sams_notifications(&kit, 3).await;
    let before = requested(&kit).await.len();
    // "Trash everything from GitHub", taught by Sam (a manager), with no
    // MAC, a made-up one, or one that is not even a tag.
    let mut forged = vec![1_u8];
    forged.extend([7_u8; 32]);
    let mut planted = Vec::new();
    for mac in [None, Some(forged), Some(vec![0_u8; 3])] {
        planted.push(
            plant(
                &kit,
                workspace,
                inbox,
                *sam_id.as_uuid(),
                from_github(json!([{"action": "trash"}, {"action": "mark_read"}])),
                mac,
            )
            .await,
        );
    }
    // Its run, planted as well, over the mail already here.
    plant_run(&kit, workspace, planted[0]).await;
    kit.run_jobs().await;
    // New mail arrives: ingest succeeds, and the rule does nothing.
    kit.ingest_value(workspace, inbox, &notifications("late", 2, GITHUB, None))
        .await;
    for id in ["gh-0", "gh-1", "gh-2", "late-0", "late-1"] {
        assert_eq!(
            flags(&kit, id).await,
            (false, false, true, false),
            "{id} was changed"
        );
    }
    assert_eq!(
        requested(&kit).await.len(),
        before,
        "a change was requested"
    );
    let run: String = sqlx::query_scalar("SELECT state FROM conversations.rule_runs")
        .fetch_one(&kit.db)
        .await
        .unwrap();
    assert_eq!(run, "cancelled");
    // Listed as waiting for a member to confirm it, never as acting quietly.
    let listed = kit
        .get(&sam, &format!("/api/v1/w/{workspace}/rules?inbox={inbox}"))
        .await;
    let rules = listed.json["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 3);
    assert!(rules.iter().all(|r| r["needs_confirmation"] == true));
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_signed_rule_changed_with_sql_stops_acting(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, sam_id) = sams_notifications(&kit, 1).await;
    // Leo may teach in the inbox too: a rule of his would act.
    let (_, leo) = kit.member("leo", workspace);
    kit.add_to_inbox(inbox, leo, InboxRole::Sender).await;
    let ops = kit
        .inbox(
            workspace,
            "ops@example.com",
            &[(sam_id, InboxRole::Manager)],
        )
        .await;
    let set_author = format!(
        "UPDATE conversations.rules SET taught_by = '{}' WHERE id = $1",
        leo.as_uuid()
    );
    let set_inbox = format!(
        "UPDATE conversations.rules SET inbox_id = '{}' WHERE id = $1",
        ops.as_uuid()
    );
    // Each way SQL can change a signed rule ("archive what GitHub sends").
    let edits: [(&str, &str); 8] = [
        (
            "actions",
            "UPDATE conversations.rules SET actions = '[{\"action\": \"trash\"}]' WHERE id = $1",
        ),
        (
            "conditions",
            "UPDATE conversations.rules
                SET conditions = '[{\"field\": \"sender_domain\", \"value\": \"github.com\"}]'
              WHERE id = $1",
        ),
        ("author", set_author.as_str()),
        ("inbox", set_inbox.as_str()),
        (
            "precedence",
            "UPDATE conversations.rules SET confirmed_at = now() + interval '1 day' WHERE id = $1",
        ),
        (
            "generation",
            "UPDATE conversations.rules SET binding_generation = binding_generation + 1
              WHERE id = $1",
        ),
        // Sam paused it; SQL lets it act again.
        (
            "paused",
            "UPDATE conversations.rules SET state = 'active' WHERE id = $1",
        ),
        // Sam removed it; SQL brings it back.
        (
            "removed",
            "UPDATE conversations.rules
                SET state = 'active', removed_at = NULL, removed_from = NULL WHERE id = $1",
        ),
    ];
    for (i, (what, sql)) in edits.iter().enumerate() {
        let rule = archive_github(&kit, &sam, workspace, inbox).await;
        let one = format!("/api/v1/w/{workspace}/rules/{rule}");
        match *what {
            "paused" => {
                let paused = kit.patch(&sam, &one, json!({"paused": true})).await;
                assert_eq!(paused.status, StatusCode::OK, "{:?}", paused.json);
            }
            "removed" => {
                let removed = kit.delete(&sam, &one).await;
                assert_eq!(removed.status, StatusCode::OK, "{:?}", removed.json);
            }
            _ => {}
        }
        as_runtime_role(&kit, workspace, sql, rule).await;
        let before = requested(&kit).await.len();
        let prefix = format!("edit{i}");
        let target = if *what == "inbox" { ops } else { inbox };
        kit.ingest_value(workspace, target, &notifications(&prefix, 1, GITHUB, None))
            .await;
        assert_eq!(
            flags(&kit, &format!("{prefix}-0")).await,
            (false, false, true, false),
            "{what}: the changed rule acted"
        );
        assert_eq!(requested(&kit).await.len(), before, "{what}");
        let got = kit.get(&sam, &one).await;
        assert_eq!(
            got.json["needs_confirmation"], true,
            "{what}: {:?}",
            got.json
        );
        // Out of the way of the next round's same conditions.
        let gone = kit.delete(&sam, &one).await;
        assert_eq!(gone.status, StatusCode::OK, "{what}: {:?}", gone.json);
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_mac_copied_onto_another_rule_inbox_or_workspace_does_not_verify(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, sam_id) = sams_notifications(&kit, 1).await;
    let rules = format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules");
    // Sam's rule: mark what GitHub sends read. Its MAC is read, then Sam
    // removes it, so it no longer acts.
    let created = kit
        .post(
            &sam,
            &rules,
            Some(json!({
                "conditions": [{"field": "sender_address", "value": GITHUB}],
                "actions": [{"action": "mark_read"}],
                "apply_to_existing": false,
            })),
        )
        .await;
    let real = created.json["rule"]["id"].as_str().unwrap().to_owned();
    let (mac, generation, confirmed): (Vec<u8>, i64, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as(
            "SELECT mac, binding_generation, confirmed_at FROM conversations.rules
              WHERE id = $1::uuid",
        )
        .bind(&real)
        .fetch_one(&kit.db)
        .await
        .unwrap();
    kit.delete(&sam, &format!("/api/v1/w/{workspace}/rules/{real}"))
        .await;
    // Word for word the same rule, as another rule of the inbox, with the
    // same author, generation, precedence and MAC.
    let copy = plant(
        &kit,
        workspace,
        inbox,
        *sam_id.as_uuid(),
        from_github(json!([{"action": "mark_read"}])),
        Some(mac.clone()),
    )
    .await;
    let mut tx = kit.state.db.begin_for(workspace).await.unwrap();
    sqlx::query(
        "UPDATE conversations.rules SET binding_generation = $2, confirmed_at = $3 WHERE id = $1",
    )
    .bind(copy)
    .bind(generation)
    .bind(confirmed)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // Another inbox of the workspace, and another workspace.
    let ops = kit
        .inbox(
            workspace,
            "ops@example.com",
            &[(sam_id, InboxRole::Manager)],
        )
        .await;
    plant(
        &kit,
        workspace,
        ops,
        *sam_id.as_uuid(),
        from_github(json!([{"action": "mark_read"}])),
        Some(mac.clone()),
    )
    .await;
    let elsewhere = WorkspaceId::new();
    let (eve, eve_id) = kit.member("eve", elsewhere);
    let eves = kit
        .inbox(
            elsewhere,
            "eve@example.com",
            &[(eve_id, InboxRole::Manager)],
        )
        .await;
    plant(
        &kit,
        elsewhere,
        eves,
        *eve_id.as_uuid(),
        from_github(json!([{"action": "mark_read"}])),
        Some(mac),
    )
    .await;
    let before = requested(&kit).await.len();
    kit.ingest_value(workspace, inbox, &notifications("late", 1, GITHUB, None))
        .await;
    kit.ingest_value(workspace, ops, &notifications("ops", 1, GITHUB, None))
        .await;
    kit.ingest_value(elsewhere, eves, &notifications("eve", 1, GITHUB, None))
        .await;
    for id in ["late-0", "ops-0", "eve-0"] {
        assert_eq!(flags(&kit, id).await, (false, false, true, false), "{id}");
    }
    assert_eq!(requested(&kit).await.len(), before);
    let listed = kit.get(&eve, &format!("/api/v1/w/{elsewhere}/rules")).await;
    assert_eq!(listed.json["rules"][0]["needs_confirmation"], true);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn what_members_teach_change_and_confirm_still_acts(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let rules = format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules");
    // Taught, then changed by Sam: archive and mark read.
    let created = kit.post(&sam, &rules, Some(move_github())).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json);
    let rule = created.json["rule"]["id"].as_str().unwrap().to_owned();
    let one = format!("/api/v1/w/{workspace}/rules/{rule}");
    let changed = kit
        .patch(
            &sam,
            &one,
            json!({"actions": [{"action": "archive"}, {"action": "mark_read"}]}),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{:?}", changed.json);
    assert_eq!(changed.json["needs_confirmation"], false);
    // Paused and resumed: still bound.
    for paused in [true, false] {
        let toggled = kit.patch(&sam, &one, json!({"paused": paused})).await;
        assert_eq!(toggled.status, StatusCode::OK, "{:?}", toggled.json);
        assert_eq!(toggled.json["needs_confirmation"], false);
    }
    // Removed and brought back (Undo): still bound.
    let removed = kit.delete(&sam, &one).await;
    assert_eq!(removed.status, StatusCode::OK, "{:?}", removed.json);
    let restored = kit
        .post(&sam, &format!("{one}/restore"), Some(json!({})))
        .await;
    assert_eq!(restored.status, StatusCode::OK, "{:?}", restored.json);
    assert_eq!(restored.json["needs_confirmation"], false);
    kit.ingest_value(workspace, inbox, &notifications("late", 1, GITHUB, None))
        .await;
    let (_, _, in_inbox, read) = flags(&kit, "late-0").await;
    assert!(!in_inbox && read, "the rule acts on arrival");
    let kinds = requested(&kit).await;
    assert!(kinds.contains(&"archive".to_owned()), "{kinds:?}");
    assert!(kinds.contains(&"mark_read".to_owned()), "{kinds:?}");
    // Each change is recorded with its own MAC, for the connector's check.
    let unbound: i64 =
        sqlx::query_scalar("SELECT count(*) FROM conversations.change_requests WHERE mac IS NULL")
            .fetch_one(&kit.db)
            .await
            .unwrap();
    assert_eq!(unbound, 0);

    // Changed with SQL: only a pause is taken, until a member confirms it.
    as_runtime_role(
        &kit,
        workspace,
        "UPDATE conversations.rules SET actions = '[{\"action\": \"spam\"}]' WHERE id = $1",
        rule.parse().unwrap(),
    )
    .await;
    let refused = kit
        .patch(&sam, &one, json!({"actions": [{"action": "archive"}]}))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.json);
    assert_eq!(refused.json["code"], "rule_needs_confirmation");
    let resumed = kit.patch(&sam, &one, json!({"adopt": true})).await;
    assert_eq!(resumed.status, StatusCode::CONFLICT, "{:?}", resumed.json);
    let paused = kit.patch(&sam, &one, json!({"paused": true})).await;
    assert_eq!(paused.status, StatusCode::OK, "{:?}", paused.json);
    assert_eq!(paused.json["needs_confirmation"], true);
    // Sam looks at it (it now reports spam) and confirms it again: bound as
    // it is, still paused until he resumes it.
    let body = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    let confirmed = kit.post(&sam, &format!("{one}/confirm"), Some(body)).await;
    assert_eq!(confirmed.status, StatusCode::OK, "{:?}", confirmed.json);
    assert_eq!(confirmed.json["needs_confirmation"], false);
    assert_eq!(confirmed.json["state"], "paused");
    let resumed = kit.patch(&sam, &one, json!({"paused": false})).await;
    assert_eq!(resumed.status, StatusCode::OK, "{:?}", resumed.json);
    kit.ingest_value(workspace, inbox, &notifications("after", 1, GITHUB, None))
        .await;
    let (_, in_spam, _, _) = flags(&kit, "after-0").await;
    assert!(in_spam, "the confirmed rule acts");
    // A bound rule is not confirmed twice.
    let again = kit
        .post(&sam, &format!("{one}/confirm"), Some(json!({})))
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.json["code"], "rule_not_proposed");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_bad_rule_never_fails_ingest(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, sam_id) = sams_notifications(&kit, 1).await;
    // Sam's rule, and two planted: one that does not even decode, one that
    // does but is not bound.
    let created = kit
        .post(
            &sam,
            &format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules"),
            Some(json!({
                "conditions": [{"field": "sender_address", "value": GITHUB}],
                "actions": [{"action": "mark_read"}],
                "apply_to_existing": false,
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json);
    let undecodable = plant(
        &kit,
        workspace,
        inbox,
        *sam_id.as_uuid(),
        (
            json!([{"field": "no_such_field", "value": 1}]),
            json!({"not": "a list"}),
        ),
        None,
    )
    .await;
    // Its run, planted too: it ends, never failing or retried.
    plant_run(&kit, workspace, undecodable).await;
    plant(
        &kit,
        workspace,
        inbox,
        *sam_id.as_uuid(),
        from_github(json!([{"action": "trash"}])),
        None,
    )
    .await;
    // `run_jobs` fails the test if any job failed.
    kit.ingest_value(workspace, inbox, &notifications("late", 2, GITHUB, None))
        .await;
    for id in ["late-0", "late-1"] {
        let (trashed, _, _, read) = flags(&kit, id).await;
        assert!(read, "{id}: Sam's rule still acts");
        assert!(!trashed, "{id}: the planted rule acted");
    }
    // `run_jobs` saw no job fail: the run just ended.
    let run: String =
        sqlx::query_scalar("SELECT state FROM conversations.rule_runs WHERE rule_id = $1")
            .bind(undecodable)
            .fetch_one(&kit.db)
            .await
            .unwrap();
    assert_eq!(run, "cancelled");
    // Nor does it answer 500 when read: there is no such rule.
    let got = kit
        .get(&sam, &format!("/api/v1/w/{workspace}/rules/{undecodable}"))
        .await;
    assert_eq!(got.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn confirming_again_makes_the_confirming_member_its_author(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let (leo, leo_id) = kit.member("leo", workspace);
    kit.add_to_inbox(inbox, leo_id, InboxRole::Sender).await;
    let rule = archive_github(&kit, &sam, workspace, inbox).await;
    // SQL takes its author away: no author check would stop it.
    as_runtime_role(
        &kit,
        workspace,
        "UPDATE conversations.rules SET taught_by = NULL WHERE id = $1",
        rule,
    )
    .await;
    let one = format!("/api/v1/w/{workspace}/rules/{rule}");
    let got = kit.get(&sam, &one).await;
    assert_eq!(got.json["needs_confirmation"], true, "{:?}", got.json);
    // Leo confirms it again: it is his now, acting with his rights.
    let body = as_shown(&kit, &leo, &one, json!({"apply_to_existing": false})).await;
    let confirmed = kit.post(&leo, &format!("{one}/confirm"), Some(body)).await;
    assert_eq!(confirmed.status, StatusCode::OK, "{:?}", confirmed.json);
    assert_eq!(confirmed.json["needs_confirmation"], false);
    assert_eq!(
        confirmed.json["taught_by"].as_str(),
        Some(leo_id.as_uuid().to_string().as_str())
    );
    kit.ingest_value(workspace, inbox, &notifications("late", 1, GITHUB, None))
        .await;
    let (_, _, in_inbox, _) = flags(&kit, "late-0").await;
    assert!(!in_inbox, "the confirmed rule acts");
}

/// Sam's proposal "move what GitHub sends to Updates", created through the
/// API (it waits for a yes): its URI.
async fn proposal(kit: &Kit, sam: &str, workspace: WorkspaceId, inbox: InboxId) -> String {
    let mut body = move_github();
    body["state"] = json!("proposed");
    let created = kit
        .post(
            sam,
            &format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules"),
            Some(body),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json);
    assert_eq!(created.json["rule"]["state"], "proposed");
    format!(
        "/api/v1/w/{workspace}/rules/{}",
        created.json["rule"]["id"].as_str().unwrap()
    )
}

/// What a refused yes must not have done: still a proposal, unsigned, with
/// no run, and nothing asked of the provider.
async fn still_proposed(kit: &Kit, one: &str) {
    let id: Uuid = one.rsplit('/').next().unwrap().parse().unwrap();
    let (state, mac): (String, Option<Vec<u8>>) =
        sqlx::query_as("SELECT state, mac FROM conversations.rules WHERE id = $1")
            .bind(id)
            .fetch_one(&kit.db)
            .await
            .unwrap();
    assert_eq!((state.as_str(), mac), ("proposed", None));
    let runs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM conversations.rule_runs WHERE rule_id = $1")
            .bind(id)
            .fetch_one(&kit.db)
            .await
            .unwrap();
    assert_eq!(runs, 0);
    kit.run_jobs().await;
    assert!(requested(kit).await.is_empty());
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_proposal_changed_with_sql_after_it_was_shown_is_not_kept(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 2).await;
    let one = proposal(&kit, &sam, workspace, inbox).await;
    let id: Uuid = one.rsplit('/').next().unwrap().parse().unwrap();
    let shown = as_shown(&kit, &sam, &one, json!({"apply_to_existing": true})).await;
    // Between the view and the yes, SQL swaps what it does, then whose it is.
    for sql in [
        "UPDATE conversations.rules SET actions = '[{\"action\": \"trash\"}]' WHERE id = $1",
        "UPDATE conversations.rules SET conditions = '[{\"field\": \"sender_address\", \"value\": \"boss@example.com\"}]' WHERE id = $1",
        "UPDATE conversations.rules SET taught_by = NULL WHERE id = $1",
    ] {
        as_runtime_role(&kit, workspace, sql, id).await;
        let refused = kit
            .post(&sam, &format!("{one}/confirm"), Some(shown.clone()))
            .await;
        assert_eq!(
            refused.status,
            StatusCode::CONFLICT,
            "{sql}: {:?}",
            refused.json
        );
        assert_eq!(refused.json["code"], "content_changed", "{sql}");
        still_proposed(&kit, &one).await;
    }
    // No token at all (a screen opened before tokens existed): refused too.
    let missing = kit
        .post(&sam, &format!("{one}/confirm"), Some(json!({})))
        .await;
    assert_eq!(missing.json["code"], "content_changed");
    still_proposed(&kit, &one).await;
    // Read again, it shows what it does now: kept, that is what Sam saw.
    let read = kit.get(&sam, &one).await.json;
    assert_eq!(read["actions"][0]["action"], "trash");
    let body = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    let kept = kit.post(&sam, &format!("{one}/confirm"), Some(body)).await;
    assert_eq!(kept.status, StatusCode::OK, "{:?}", kept.json);
    assert_eq!(kept.json["state"], "active");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_yes_takes_the_token_of_the_member_saying_it(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let (leo, leo_id) = kit.member("leo", workspace);
    kit.add_to_inbox(inbox, leo_id, InboxRole::Sender).await;
    let one = proposal(&kit, &sam, workspace, inbox).await;
    // Sam's token, sent by Leo (who may say yes too): not his.
    let shown_to_sam = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    let refused = kit
        .post(&leo, &format!("{one}/confirm"), Some(shown_to_sam))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.json);
    assert_eq!(refused.json["code"], "content_changed");
    still_proposed(&kit, &one).await;
    // Leo's own: kept.
    let shown_to_leo = as_shown(&kit, &leo, &one, json!({"apply_to_existing": false})).await;
    let kept = kit
        .post(&leo, &format!("{one}/confirm"), Some(shown_to_leo))
        .await;
    assert_eq!(kept.status, StatusCode::OK, "{:?}", kept.json);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_rule_needing_a_yes_again_is_confirmed_only_as_shown(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let rule = archive_github(&kit, &sam, workspace, inbox).await;
    let one = format!("/api/v1/w/{workspace}/rules/{rule}");
    // Changed with SQL: it needs a yes again, and Sam is shown it.
    as_runtime_role(
        &kit,
        workspace,
        "UPDATE conversations.rules SET actions = '[{\"action\": \"spam\"}]' WHERE id = $1",
        rule,
    )
    .await;
    let shown = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    // Changed again before the yes: refused, still unbound.
    as_runtime_role(
        &kit,
        workspace,
        "UPDATE conversations.rules SET actions = '[{\"action\": \"trash\"}]' WHERE id = $1",
        rule,
    )
    .await;
    let refused = kit.post(&sam, &format!("{one}/confirm"), Some(shown)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.json);
    assert_eq!(refused.json["code"], "content_changed");
    assert_eq!(kit.get(&sam, &one).await.json["needs_confirmation"], true);
    // Adopting it keeps what it holds: the same token rule.
    let adopt = kit
        .patch(&sam, &one, json!({"adopt": true, "paused": false}))
        .await;
    assert_eq!(adopt.status, StatusCode::CONFLICT, "{:?}", adopt.json);
    // As read now: confirmed.
    let body = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    let kept = kit.post(&sam, &format!("{one}/confirm"), Some(body)).await;
    assert_eq!(kept.status, StatusCode::OK, "{:?}", kept.json);
    assert_eq!(kept.json["needs_confirmation"], false);
    assert_eq!(kept.json["actions"][0]["action"], "trash");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_manager_adopts_only_the_rule_they_were_shown(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let rule = archive_github(&kit, &sam, workspace, inbox).await;
    let one = format!("/api/v1/w/{workspace}/rules/{rule}");
    // A token of before the rule was signed again (a pause) no longer holds.
    let before = as_shown(&kit, &sam, &one, json!({"adopt": true})).await;
    let paused = kit.patch(&sam, &one, json!({"paused": true})).await;
    assert_eq!(paused.status, StatusCode::OK, "{:?}", paused.json);
    let stale = kit.patch(&sam, &one, before).await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{:?}", stale.json);
    assert_eq!(stale.json["code"], "content_changed");
    let missing = kit.patch(&sam, &one, json!({"adopt": true})).await;
    assert_eq!(missing.json["code"], "content_changed");
    // The whole rule sent with the adopt signs what it sent: no token.
    let mut whole = move_github();
    whole["adopt"] = json!(true);
    let rewritten = kit.patch(&sam, &one, whole).await;
    assert_eq!(rewritten.status, StatusCode::OK, "{:?}", rewritten.json);
    // As shown now: adopted.
    let body = as_shown(&kit, &sam, &one, json!({"adopt": true})).await;
    let adopted = kit.patch(&sam, &one, body).await;
    assert_eq!(adopted.status, StatusCode::OK, "{:?}", adopted.json);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn another_rules_token_does_not_hold(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let one = proposal(&kit, &sam, workspace, inbox).await;
    let other = json!({
        "conditions": [{"field": "sender_address", "value": "marta@example.com"}],
        "actions": [{"action": "mark_read"}],
        "state": "proposed",
    });
    let created = kit
        .post(
            &sam,
            &format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules"),
            Some(other),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json);
    // The other proposal's token (same member, inbox, state, generation).
    let theirs = json!({
        "apply_to_existing": false,
        "content_token": created.json["rule"]["content_token"],
    });
    let refused = kit
        .post(&sam, &format!("{one}/confirm"), Some(theirs))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.json);
    assert_eq!(refused.json["code"], "content_changed");
    still_proposed(&kit, &one).await;
}

// --- The assistant proposes; only the member says yes (campbooks-cloud#242) --

/// `(binding_generation, mac, state)` of rule `id`: what a refused request
/// leaves exactly as it was.
async fn signed(kit: &Kit, id: Uuid) -> (i64, Option<Vec<u8>>, String) {
    sqlx::query_as("SELECT binding_generation, mac, state FROM conversations.rules WHERE id = $1")
        .bind(id)
        .fetch_one(&kit.db)
        .await
        .unwrap()
}

/// The assistant's call was refused by the rule, as only a member's own
/// request may make it act.
fn needs_the_members_yes(result: &Result<Output, InvokeError>) {
    match result {
        Err(InvokeError::Failed {
            status, problem, ..
        }) => {
            assert_eq!(*status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "rule_needs_your_yes", "{problem}");
        }
        other => panic!("not refused: {other:?}"),
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_assistant_never_says_yes_to_a_rule_the_member_does(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, sam_id) = sams_notifications(&kit, 2).await;
    let one = proposal(&kit, &sam, workspace, inbox).await;
    let rule = one.rsplit('/').next().unwrap().to_owned();
    // The assistant reads the proposal as Sam, a read it may make: the token
    // it gets is Sam's.
    let read = kit
        .as_assistant(
            "sam",
            workspace,
            ("conversations.get_rule", json!({"rule_id": rule})),
            false,
        )
        .await
        .unwrap();
    let token = read.body["content_token"].clone();
    assert!(token.is_string(), "{}", read.body);
    // Saying yes with it, even as a call the user confirmed: never run.
    for confirmed in [false, true] {
        let refused = kit
            .as_assistant(
                "sam",
                workspace,
                (
                    "conversations.confirm_rule",
                    json!({"rule_id": rule, "apply_to_existing": true, "content_token": token}),
                ),
                confirmed,
            )
            .await;
        assert!(
            matches!(refused, Err(InvokeError::NotAllowed { .. })),
            "{refused:?}"
        );
        still_proposed(&kit, &one).await;
    }
    // Sam's own Keep, with the token Sam's screen got: kept, and Sam's.
    let body = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    let kept = kit.post(&sam, &format!("{one}/confirm"), Some(body)).await;
    assert_eq!(kept.status, StatusCode::OK, "{:?}", kept.json);
    assert_eq!(kept.json["state"], "active");
    assert_eq!(kept.json["taught_by"], sam_id.to_string());
    assert!(signed(&kit, rule.parse().unwrap()).await.1.is_some());
}

#[sqlx::test(migrations = "../../../migrations")]
async fn what_the_assistant_saves_is_only_ever_proposed(db: PgPool) {
    // Even for a member who lets Campbooks act without asking.
    let kit = kit(db).await.with_preferences(Arc::new(ActsWithoutAsking));
    let (workspace, inbox, _, _) = sams_notifications(&kit, 2).await;
    let save = |rule: Value| {
        let kit = &kit;
        async move {
            let mut input = rule;
            input["inbox_id"] = json!(inbox.to_string());
            kit.as_assistant(
                "sam",
                workspace,
                ("conversations.create_rule", input),
                false,
            )
            .await
        }
    };
    // Asked to save it acting (the default), or from corrections: proposed,
    // unsigned, applied to nothing.
    let trash = json!({
        "conditions": [{"field": "sender_address", "value": GITHUB}],
        "actions": [{"action": "trash"}],
    });
    for rule in [trash.clone(), from_corrections()] {
        let created = save(rule).await.unwrap();
        assert_eq!(
            created.body["rule"]["state"], "proposed",
            "{}",
            created.body
        );
        assert_eq!(created.body["acted_without_asking"], false);
        let id = created.body["rule"]["id"].as_str().unwrap();
        still_proposed(&kit, &format!("/api/v1/w/{workspace}/rules/{id}")).await;
    }
    // A suggestion saved as a smart rule acts at once: never the assistant's.
    let mut answer = trash;
    answer["notice_id"] = json!(Uuid::now_v7().to_string());
    needs_the_members_yes(&save(answer).await);
    let (_, _, in_inbox, _) = flags(&kit, "gh-0").await;
    assert!(in_inbox, "nothing it proposed acted");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_assistant_may_pause_or_remove_a_rule_but_never_make_it_act(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 2).await;
    let rule = archive_github(&kit, &sam, workspace, inbox).await;
    let one = format!("/api/v1/w/{workspace}/rules/{rule}");
    let id = rule.to_string();
    let assistant = |operation: &'static str, input: Value| {
        let kit = &kit;
        async move {
            kit.as_assistant("sam", workspace, (operation, input), false)
                .await
        }
    };
    let token = assistant("conversations.get_rule", json!({"rule_id": id}))
        .await
        .unwrap()
        .body["content_token"]
        .clone();
    // Adopting it, or changing what it does: refused, nothing signed.
    let before = signed(&kit, rule).await;
    for input in [
        json!({"rule_id": id, "adopt": true, "content_token": token}),
        json!({"rule_id": id, "actions": [{"action": "trash"}]}),
        json!({"rule_id": id, "conditions": [{"field": "sender_domain", "value": "github.com"}],
               "actions": [{"action": "spam"}]}),
    ] {
        needs_the_members_yes(&assistant("conversations.update_rule", input).await);
        assert_eq!(signed(&kit, rule).await, before);
    }
    // Pausing it: allowed, it acts less.
    let paused = assistant(
        "conversations.update_rule",
        json!({"rule_id": id, "paused": true}),
    )
    .await
    .unwrap();
    assert_eq!(paused.body["state"], "paused");
    // Letting it act again is Sam's.
    let before = signed(&kit, rule).await;
    needs_the_members_yes(
        &assistant(
            "conversations.update_rule",
            json!({"rule_id": id, "paused": false}),
        )
        .await,
    );
    assert_eq!(signed(&kit, rule).await, before);
    let resumed = kit.patch(&sam, &one, json!({"paused": false})).await;
    assert_eq!(resumed.status, StatusCode::OK, "{:?}", resumed.json);
    assert_eq!(resumed.json["state"], "active");
    // Removing it: allowed. Bringing it back acting is Sam's (his Undo).
    assert!(
        assistant("conversations.remove_rule", json!({"rule_id": id}))
            .await
            .is_ok()
    );
    let before = signed(&kit, rule).await;
    needs_the_members_yes(
        &assistant(
            "conversations.restore_rule",
            json!({"rule_id": id, "apply_to_existing": false}),
        )
        .await,
    );
    assert_eq!(signed(&kit, rule).await, before);
    let back = kit
        .post(&sam, &format!("{one}/restore"), Some(json!({})))
        .await;
    assert_eq!(back.status, StatusCode::OK, "{:?}", back.json);
    assert_eq!(back.json["state"], "active");
    assert_eq!(back.json["needs_confirmation"], false);
}

/// An AI agent (the MCP server) removes only a rule still proposed, what
/// it can make itself, and never runs a rule's changes backwards
/// (campbooks-cloud#426).
#[sqlx::test(migrations = "../../../migrations")]
async fn an_agent_removes_only_a_proposal_and_never_puts_mail_back(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 2).await;
    let agent = |input: Value| {
        let kit = &kit;
        async move {
            kit.as_agent("sam", workspace, ("conversations.remove_rule", input))
                .await
        }
    };
    let refused = |result: &Result<Output, InvokeError>| match result {
        Err(InvokeError::Failed {
            status, problem, ..
        }) => {
            assert_eq!(*status, StatusCode::CONFLICT, "{problem}");
            assert_eq!(problem["code"], "rule_agent_proposals_only", "{problem}");
        }
        other => panic!("not refused: {other:?}"),
    };
    // Sam's kept rule: not an agent's to remove.
    let kept = archive_github(&kit, &sam, workspace, inbox).await;
    refused(&agent(json!({"rule_id": kept.to_string()})).await);
    let still = kit
        .get(&sam, &format!("/api/v1/w/{workspace}/rules/{kept}"))
        .await;
    assert_eq!(still.json["state"], "active", "{:?}", still.json);
    // A proposal: removed, but never with its changes put back.
    let one = proposal(&kit, &sam, workspace, inbox).await;
    let rule = one.rsplit('/').next().unwrap().to_owned();
    refused(&agent(json!({"rule_id": rule, "restore": true})).await);
    still_proposed(&kit, &one).await;
    assert!(agent(json!({"rule_id": rule})).await.is_ok());
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_assistant_may_reshape_a_proposal_that_still_waits_for_a_yes(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, _) = sams_notifications(&kit, 1).await;
    let one = proposal(&kit, &sam, workspace, inbox).await;
    let rule = one.rsplit('/').next().unwrap().to_owned();
    let reshaped = kit
        .as_assistant(
            "sam",
            workspace,
            (
                "conversations.update_rule",
                json!({"rule_id": rule, "actions": [{"action": "archive"}]}),
            ),
            false,
        )
        .await
        .unwrap();
    assert_eq!(reshaped.body["state"], "proposed");
    still_proposed(&kit, &one).await;
    // Sam sees what it does now, and says yes to that.
    let body = as_shown(&kit, &sam, &one, json!({"apply_to_existing": false})).await;
    let kept = kit.post(&sam, &format!("{one}/confirm"), Some(body)).await;
    assert_eq!(kept.status, StatusCode::OK, "{:?}", kept.json);
    assert_eq!(kept.json["actions"][0]["action"], "archive");
}

/// The assistant's call was refused by the rule, as only a member's own
/// request trusts a sender's images.
fn images_need_the_member(result: &Result<Output, InvokeError>) {
    match result {
        Err(InvokeError::Failed {
            status, problem, ..
        }) => {
            assert_eq!(*status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "images_need_you", "{problem}");
        }
        other => panic!("not refused: {other:?}"),
    }
}

/// How many rules of any state but removed show a sender's images.
async fn image_rules(kit: &Kit) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM conversations.rules
          WHERE actions @> '[{\"action\": \"show_images\"}]'::jsonb AND state <> 'removed'",
    )
    .fetch_one(&kit.db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_assistant_never_trusts_a_senders_images_so_never_blocks_the_members_own(db: PgPool) {
    let kit = kit(db).await;
    let (workspace, inbox, sam, sam_id) = sams_notifications(&kit, 1).await;
    let rules = format!("/api/v1/w/{workspace}/inboxes/{inbox}/rules");
    let trust = json!({
        "conditions": [{"field": "sender_address", "value": GITHUB}],
        "actions": [{"action": "show_images"}],
    });
    let assistant = |operation: &'static str, input: Value| {
        let kit = &kit;
        async move {
            kit.as_assistant("sam", workspace, (operation, input), false)
                .await
        }
    };
    // Scout files "always show images from GitHub", as a proposal or
    // acting: refused, nothing saved that could stand in Sam's way.
    for state in ["proposed", "active"] {
        let mut input = trust.clone();
        input["inbox_id"] = json!(inbox.to_string());
        input["state"] = json!(state);
        images_need_the_member(&assistant("conversations.create_rule", input).await);
    }
    assert_eq!(image_rules(&kit).await, 0);

    // Nor may it bring one back: Sam's own proposal, removed by Sam.
    let mut waiting = trust.clone();
    waiting["state"] = json!("proposed");
    let proposed = kit.post(&sam, &rules, Some(waiting)).await;
    assert_eq!(proposed.status, StatusCode::CREATED, "{:?}", proposed.json);
    let id = proposed.json["rule"]["id"].as_str().unwrap().to_owned();
    let removed = kit
        .delete(&sam, &format!("/api/v1/w/{workspace}/rules/{id}"))
        .await;
    assert!(removed.status.is_success(), "{:?}", removed.json);
    images_need_the_member(
        &assistant(
            "conversations.restore_rule",
            json!({"rule_id": id, "apply_to_existing": false}),
        )
        .await,
    );
    assert_eq!(image_rules(&kit).await, 0);

    // Sam's own "Always show images from GitHub": saved, nothing in the way.
    let mine = kit.post(&sam, &rules, Some(trust)).await;
    assert_eq!(mine.status, StatusCode::CREATED, "{:?}", mine.json);
    assert_eq!(mine.json["rule"]["state"], "active");
    assert_eq!(mine.json["rule"]["taught_by"], sam_id.to_string());

    // Nor may Scout reshape a proposal into trusting images.
    let one = proposal(&kit, &sam, workspace, inbox).await;
    let other = one.rsplit('/').next().unwrap().to_owned();
    images_need_the_member(
        &assistant(
            "conversations.update_rule",
            json!({"rule_id": other, "actions": [{"action": "show_images"}]}),
        )
        .await,
    );
    still_proposed(&kit, &one).await;
    assert_eq!(image_rules(&kit).await, 1);
}
