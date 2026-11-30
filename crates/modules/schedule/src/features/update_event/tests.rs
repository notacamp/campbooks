//! What an AI agent (the MCP server, campbooks-cloud#426) may do to an
//! event: change, delete and bring back the member's own, never one other
//! people are on.

use axum::http::StatusCode;
use campbooks_kernel::{operations::InvokeError, tenancy::WorkspaceId};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::testkit::Kit;

/// Make an event on Ana's Campbooks calendar; its id.
async fn make(kit: &Kit, token: &str, workspace: WorkspaceId) -> String {
    let made = kit
        .post(
            token,
            &format!("/api/v1/w/{workspace}/schedule/events"),
            Some(json!({
                "title": "Dentist",
                "kind": "appointment",
                "starts": "2026-12-12T15:00:00+00:00",
            })),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.json);
    made.json["id"].as_str().unwrap().to_owned()
}

fn has_guests(result: Result<campbooks_kernel::operations::Output, InvokeError>) {
    match result {
        Err(InvokeError::Failed {
            status, problem, ..
        }) => {
            assert_eq!(status, StatusCode::CONFLICT, "{problem}");
            assert_eq!(problem["code"], "event_has_guests", "{problem}");
        }
        other => panic!("not refused: {other:?}"),
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn an_agent_keeps_off_events_other_people_are_on(db: PgPool) {
    let kit = Kit::new(db).await;
    let ws = WorkspaceId::new();
    let (ana, _) = kit.member("ana", ws);
    let agent = |operation: &'static str, input: Value| {
        let kit = &kit;
        async move { kit.as_agent("ana", ws, (operation, input)).await }
    };

    // Ana's own event: the agent changes, deletes and brings it back.
    let own = make(&kit, &ana, ws).await;
    let changed = agent(
        "schedule.update_event",
        json!({"event_id": own, "title": "Dentist, moved"}),
    )
    .await
    .unwrap();
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    let deleted = agent("schedule.delete_event", json!({"event_id": own}))
        .await
        .unwrap();
    let token = deleted.body["undo_token"].clone();
    agent(
        "schedule.restore_event",
        json!({"event_id": own, "undo_token": token}),
    )
    .await
    .unwrap();

    // An event other people are on (an attendee list, or another's
    // organising): refused, whatever the agent asks.
    for shared in [
        "UPDATE schedule.events SET response = 'accepted' WHERE id = $1",
        "UPDATE schedule.events SET organizer_address = 'org@example.com',
                organizer_self = false WHERE id = $1",
    ] {
        let id = make(&kit, &ana, ws).await;
        sqlx::query(shared)
            .bind(id.parse::<sqlx::types::Uuid>().unwrap())
            .execute(&kit.db)
            .await
            .unwrap();
        has_guests(
            agent(
                "schedule.update_event",
                json!({"event_id": id, "title": "Moved"}),
            )
            .await,
        );
        has_guests(agent("schedule.delete_event", json!({"event_id": id})).await);
        // Ana deletes it herself: the agent may not bring it back either.
        let uri = format!("/api/v1/w/{ws}/schedule/events/{id}");
        let deleted = kit.delete(&ana, &uri).await;
        assert_eq!(deleted.status, StatusCode::OK, "{:?}", deleted.json);
        has_guests(
            agent(
                "schedule.restore_event",
                json!({"event_id": id, "undo_token": deleted.json["undo_token"]}),
            )
            .await,
        );
    }

    // An event made by an agent invites no one: the input has no attendees.
    let refused = agent(
        "schedule.create_event",
        json!({"title": "Lunch", "starts": "2026-12-13T12:00:00+00:00",
            "attendees": [{"email": "bob@example.com"}]}),
    )
    .await;
    assert!(
        matches!(&refused, Err(InvokeError::Failed { status, .. }) if status.is_client_error()),
        "{refused:?}"
    );
}
