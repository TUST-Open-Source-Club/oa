//! P0 活动筹备清单关联失败用例（TDD 红阶段）。
//!
//! 约定：
//! - 活动 DTO 返回 `taskProjectId` / `taskBoardId` / `checklistTemplate`；
//! - `PUT /events/{id}/checklist` `{ projectId, boardId, templateKey }` 回写筹备项目/看板；
//! - 只有活动管理员可写；重复调用幂等（覆盖为同一值不报错）。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::json;
use uuid::Uuid;

async fn create_event(app: &TestApp, token: &str, slug: &str) -> String {
    let response = request(
        &app.app,
        "POST",
        "/api/v1/event/events",
        Some(token),
        Some(&json!({ "slug": slug, "title": "招新宣讲", "capacity": 50 })),
    )
    .await;
    response.expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn attach_checklist_and_read_back() {
    let app = spawn().await;
    let admin = Uuid::now_v7();
    let token = issue_token(&app, admin);
    let event_id = create_event(&app, &token, "recruit-talk").await;
    let project_id = Uuid::now_v7();
    let board_id = Uuid::now_v7();

    let updated = request(
        &app.app,
        "PUT",
        &format!("/api/v1/event/events/{event_id}/checklist"),
        Some(&token),
        Some(&json!({ "projectId": project_id, "boardId": board_id, "templateKey": "recruit" })),
    )
    .await;
    let updated = updated.expect(StatusCode::OK);
    assert_eq!(updated["taskProjectId"], project_id.to_string());
    assert_eq!(updated["taskBoardId"], board_id.to_string());
    assert_eq!(updated["checklistTemplate"], "recruit");

    // 幂等重复
    let again = request(
        &app.app,
        "PUT",
        &format!("/api/v1/event/events/{event_id}/checklist"),
        Some(&token),
        Some(&json!({ "projectId": project_id, "boardId": board_id, "templateKey": "recruit" })),
    )
    .await;
    again.expect(StatusCode::OK);

    // 列表也带
    let list = request(&app.app, "GET", "/api/v1/event/events", Some(&token), None).await;
    let list = list.expect(StatusCode::OK);
    let row = list
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == event_id)
        .unwrap();
    assert_eq!(row["taskBoardId"], board_id.to_string());
}

#[tokio::test]
async fn checklist_requires_event_admin() {
    let app = spawn().await;
    let admin = Uuid::now_v7();
    let outsider = Uuid::now_v7();
    let admin_token = issue_token(&app, admin);
    let outsider_token = issue_token(&app, outsider);
    let event_id = create_event(&app, &admin_token, "lecture").await;

    let denied = request(
        &app.app,
        "PUT",
        &format!("/api/v1/event/events/{event_id}/checklist"),
        Some(&outsider_token),
        Some(&json!({ "projectId": Uuid::now_v7(), "boardId": Uuid::now_v7() })),
    )
    .await;
    denied.expect(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn list_event_admins_for_sync() {
    let app = spawn().await;
    let admin = Uuid::now_v7();
    let token = issue_token(&app, admin);
    let event_id = create_event(&app, &token, "admins").await;

    let rows = request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/admins"),
        Some(&token),
        None,
    )
    .await;
    let rows = rows.expect(StatusCode::OK);
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["userId"], admin.to_string());

    // 非管理员看不到
    let outsider = issue_token(&app, Uuid::now_v7());
    request(
        &app.app,
        "GET",
        &format!("/api/v1/event/events/{event_id}/admins"),
        Some(&outsider),
        None,
    )
    .await
    .expect(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn finished_status_is_allowed() {
    let app = spawn().await;
    let admin = Uuid::now_v7();
    let token = issue_token(&app, admin);
    let event_id = create_event(&app, &token, "finish-me").await;
    let updated = request(
        &app.app,
        "PATCH",
        &format!("/api/v1/event/events/{event_id}"),
        Some(&token),
        Some(&json!({ "status": "finished" })),
    )
    .await;
    assert_eq!(updated.expect(StatusCode::OK)["status"], "finished");
}

#[tokio::test]
async fn issue3_only_one_checklist_wins() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let id = create_event(&app, &token, "race").await;
    let url = format!("/api/v1/event/events/{id}/checklist");
    let a = json!({"projectId":Uuid::now_v7(),"boardId":Uuid::now_v7()});
    let b = json!({"projectId":Uuid::now_v7(),"boardId":Uuid::now_v7()});
    let put = |body| request(&app.app, "PUT", &url, Some(&token), Some(body));
    let (first, second) = tokio::join!(put(&a), put(&b));
    let (winner, loser) = if first.status == StatusCode::OK {
        (&a, second)
    } else {
        second.expect(StatusCode::OK);
        (&b, first)
    };
    assert_eq!(
        loser.expect(StatusCode::CONFLICT)["code"],
        "EVENT_CHECKLIST_EXISTS"
    );
    let bound = put(winner).await.expect(StatusCode::OK);
    assert_eq!(bound["taskProjectId"], winner["projectId"]);
    assert_eq!(bound["taskBoardId"], winner["boardId"]);
}
