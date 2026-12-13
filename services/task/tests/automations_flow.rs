//! P2 自动化规则失败用例（TDD 红阶段）。
//!
//! 约定：
//! - `GET/POST /boards/{id}/automations`、`DELETE /automations/{id}`（看板 admin 管理）；
//! - trigger ∈ task.completed / task.created；action ∈ add_label / notify_assignees；
//! - add_label 需同看板标签；完成卡片时自动打标签/通知负责人（排除操作者）；
//! - 新建卡片时 task.created 规则同样生效；非法值 422；viewer 403。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup(app: &TestApp, token: &str) -> (String, String, String) {
    let project = request(
        &app.app,
        "POST",
        "/api/v1/task/projects",
        Some(token),
        Some(&json!({ "name": "自动化项目", "description": "" })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let board = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/projects/{project}/boards"),
        Some(token),
        None,
    )
    .await
    .expect(StatusCode::OK)[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let column = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/columns"),
        Some(token),
        None,
    )
    .await
    .expect(StatusCode::OK)[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    (project, board, column)
}

async fn create_label(app: &TestApp, token: &str, board: &str) -> String {
    let response = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/boards/{board}/labels"),
        Some(token),
        Some(&json!({ "name": "已完成", "color": "#22c55e" })),
    )
    .await;
    response.expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn create_rule(app: &TestApp, token: &str, board: &str, body: Value) -> TestResponse {
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/boards/{board}/automations"),
        Some(token),
        Some(&body),
    )
    .await
}

async fn create_task(app: &TestApp, token: &str, column: &str, body: Value) -> String {
    let response = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/columns/{column}/tasks"),
        Some(token),
        Some(&body),
    )
    .await;
    response.expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn completed_rule_adds_label_and_notifies() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let assignee = Uuid::now_v7();
    let owner_token = issue_token(&app, owner);
    let (project, board, column) = setup(&app, &owner_token).await;
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/projects/{project}/members"),
        Some(&owner_token),
        Some(&json!({ "userIds": [assignee] })),
    )
    .await
    .expect(StatusCode::OK);

    let label = create_label(&app, &owner_token, &board).await;
    create_rule(
        &app,
        &owner_token,
        &board,
        json!({ "trigger": "task.completed", "action": "add_label", "labelId": label }),
    )
    .await
    .expect(StatusCode::CREATED);
    create_rule(
        &app,
        &owner_token,
        &board,
        json!({ "trigger": "task.completed", "action": "notify_assignees" }),
    )
    .await
    .expect(StatusCode::CREATED);

    let task = create_task(
        &app,
        &owner_token,
        &column,
        json!({ "title": "发布招新页", "assigneeIds": [assignee] }),
    )
    .await;

    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{task}/status"),
        Some(&owner_token),
        Some(&json!({ "status": "done" })),
    )
    .await
    .expect(StatusCode::OK);

    let detail = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/tasks/{task}"),
        Some(&owner_token),
        None,
    )
    .await;
    let detail = detail.expect(StatusCode::OK);
    assert!(detail["labels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == label));

    // 通知事件
    let rows = club_bus::outbox::fetch_due(&app.state.db, 200, app.state.now())
        .await
        .expect("outbox");
    let event = rows
        .into_iter()
        .find(|row| row.event_type == "task.rule_triggered")
        .expect("应产生自动化通知")
        .payload;
    let targets: Vec<String> = event["targetUsers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(targets, vec![assignee.to_string()]);
}

#[tokio::test]
async fn created_rule_and_validation() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let viewer = Uuid::now_v7();
    let owner_token = issue_token(&app, owner);
    let viewer_token = issue_token(&app, viewer);
    let (project, board, column) = setup(&app, &owner_token).await;
    let label = create_label(&app, &owner_token, &board).await;

    create_rule(
        &app,
        &owner_token,
        &board,
        json!({ "trigger": "task.created", "action": "add_label", "labelId": label }),
    )
    .await
    .expect(StatusCode::CREATED);

    let task = create_task(&app, &owner_token, &column, json!({ "title": "新卡片" })).await;
    let detail = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/tasks/{task}"),
        Some(&owner_token),
        None,
    )
    .await;
    assert!(detail.expect(StatusCode::OK)["labels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == label));

    // 非法 trigger / action
    let bad_trigger = create_rule(
        &app,
        &owner_token,
        &board,
        json!({ "trigger": "task.updated", "action": "add_label", "labelId": label }),
    )
    .await;
    assert_eq!(
        bad_trigger.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "TASK_VALIDATION"
    );
    let bad_action = create_rule(
        &app,
        &owner_token,
        &board,
        json!({ "trigger": "task.completed", "action": "run_script" }),
    )
    .await;
    assert_eq!(
        bad_action.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "TASK_VALIDATION"
    );
    // add_label 缺 labelId
    let missing = create_rule(
        &app,
        &owner_token,
        &board,
        json!({ "trigger": "task.completed", "action": "add_label" }),
    )
    .await;
    assert_eq!(
        missing.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "TASK_VALIDATION"
    );

    // viewer 不能建规则
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/projects/{project}/members"),
        Some(&owner_token),
        Some(&json!({ "userIds": [viewer] })),
    )
    .await
    .expect(StatusCode::OK);
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/boards/{board}/members"),
        Some(&owner_token),
        Some(&json!({ "userId": viewer, "role": "viewer" })),
    )
    .await
    .expect(StatusCode::CREATED);
    create_rule(
        &app,
        &viewer_token,
        &board,
        json!({ "trigger": "task.created", "action": "notify_assignees" }),
    )
    .await
    .expect(StatusCode::FORBIDDEN);

    // 列表 + 删除
    let list = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/automations"),
        Some(&owner_token),
        None,
    )
    .await;
    let list = list.expect(StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let rule_id = list[0]["id"].as_str().unwrap().to_string();
    request(
        &app.app,
        "DELETE",
        &format!("/api/v1/task/automations/{rule_id}"),
        Some(&owner_token),
        None,
    )
    .await
    .expect(StatusCode::NO_CONTENT);
    let list = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/automations"),
        Some(&owner_token),
        None,
    )
    .await;
    assert!(list.expect(StatusCode::OK).as_array().unwrap().is_empty());
}

#[tokio::test]
async fn issue3_move_completes_once_and_reopens() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let (_, board, column) = setup(&app, &token).await;
    let cols = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/columns"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    let done = &cols[2]["id"];
    create_rule(
        &app,
        &token,
        &board,
        json!({"trigger":"task.completed","action":"notify_assignees"}),
    )
    .await
    .expect(StatusCode::CREATED);
    let task = create_task(
        &app,
        &token,
        &column,
        json!({"title":"Move","assigneeIds":[Uuid::now_v7()]}),
    )
    .await;
    let url = format!("/api/v1/task/tasks/{task}");
    let move_url = format!("{url}/move");
    let move_to = |body| request(&app.app, "POST", &move_url, Some(&token), Some(body));
    let finish = json!({"columnId":done});
    let moved = move_to(&finish).await.expect(StatusCode::OK);
    assert_eq!(moved["status"], "done");
    assert!(!moved["completedAt"].is_null());
    let changes = request(
        &app.app,
        "GET",
        &format!("{url}/changes"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(changes[0]["action"], "move");
    assert_eq!(changes[0]["before"]["status"], "active");
    assert_eq!(changes[0]["after"]["status"], "done");
    assert_eq!(&changes[0]["after"]["columnId"], done);
    assert_eq!(
        move_to(&finish).await.expect(StatusCode::OK)["completedAt"],
        moved["completedAt"]
    );
    let rows = club_bus::outbox::fetch_due(&app.state.db, 200, app.state.now())
        .await
        .unwrap();
    for kind in ["task.completed", "task.rule_triggered"] {
        assert_eq!(rows.iter().filter(|row| row.event_type == kind).count(), 1);
    }
    let reopen = json!({"columnId":column});
    let active = move_to(&reopen).await.expect(StatusCode::OK);
    assert_eq!(active["status"], "active");
    assert!(active["completedAt"].is_null());
    request(
        &app.app,
        "POST",
        &format!("{url}/status"),
        Some(&token),
        Some(&json!({"status":"terminated"})),
    )
    .await
    .expect(StatusCode::OK);
    let terminated = move_to(&finish).await.expect(StatusCode::OK);
    assert_eq!(terminated["status"], "terminated");
    assert!(terminated["completedAt"].is_null());
}

#[tokio::test]
async fn issue3_template_respects_rules_and_limit() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let (_, board, column) = setup(&app, &token).await;
    let label = create_label(&app, &token, &board).await;
    create_rule(
        &app,
        &token,
        &board,
        json!({"trigger":"task.created","action":"add_label","labelId":label}),
    )
    .await
    .expect(StatusCode::CREATED);
    let template = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/boards/{board}/templates"),
        Some(&token),
        Some(&json!({"name":"Test","title":"Template","descriptionMd":"details"})),
    )
    .await
    .expect(StatusCode::CREATED);
    let url = format!("/api/v1/task/columns/{column}");
    request(
        &app.app,
        "PATCH",
        &url,
        Some(&token),
        Some(&json!({"wipLimit":1})),
    )
    .await
    .expect(StatusCode::OK);
    let create_url = format!("{url}/tasks/from-template");
    let body = json!({"templateId":template["id"]});
    let create = || request(&app.app, "POST", &create_url, Some(&token), Some(&body));
    let card = create().await.expect(StatusCode::CREATED);
    assert_eq!(
        create().await.expect(StatusCode::UNPROCESSABLE_ENTITY)["code"],
        "TASK_WIP_LIMIT"
    );
    let detail = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/tasks/{}", card["id"].as_str().unwrap()),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(detail["labels"][0]["id"], label);
}

#[tokio::test]
async fn issue3_secondary_assignee_sees_deduplicated_task() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let peer = Uuid::now_v7();
    let token = issue_token(&app, owner);
    let (project, _, column) = setup(&app, &token).await;
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/projects/{project}/members"),
        Some(&token),
        Some(&json!({"userIds":[peer]})),
    )
    .await
    .expect(StatusCode::OK);
    let id = create_task(
        &app,
        &token,
        &column,
        json!({"title":"Shared","assigneeIds":[owner,peer,owner]}),
    )
    .await;
    let mine = request(
        &app.app,
        "GET",
        "/api/v1/task/my/tasks",
        Some(&issue_token(&app, peer)),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(mine[0]["id"], id);
    assert_eq!(mine[0]["assigneeId"], owner.to_string());
    let updated = request(
        &app.app,
        "PATCH",
        &format!("/api/v1/task/tasks/{id}"),
        Some(&token),
        Some(&json!({"assigneeIds":[peer,owner,peer]})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(updated["assigneeId"], peer.to_string());
    assert_eq!(updated["assigneeIds"], json!([peer, owner]));
}

#[tokio::test]
async fn issue3_my_tasks_excludes_archived_and_terminated() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let token = issue_token(&app, owner);
    let (_, _, column) = setup(&app, &token).await;

    let active_id = create_task(
        &app,
        &token,
        &column,
        json!({"title": "Active", "assigneeIds": [owner]}),
    )
    .await;
    let archived_id = create_task(
        &app,
        &token,
        &column,
        json!({"title": "Archived", "assigneeIds": [owner]}),
    )
    .await;
    let terminated_id = create_task(
        &app,
        &token,
        &column,
        json!({"title": "Terminated", "assigneeIds": [owner]}),
    )
    .await;

    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{archived_id}/archive"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::NO_CONTENT);
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{terminated_id}/status"),
        Some(&token),
        Some(&json!({"status": "terminated"})),
    )
    .await
    .expect(StatusCode::OK);

    let mine = request(&app.app, "GET", "/api/v1/task/my/tasks", Some(&token), None)
        .await
        .expect(StatusCode::OK);
    let ids: Vec<&str> = mine
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![active_id.as_str()]);
}

#[tokio::test]
async fn issue3_repeat_done_status_preserves_completed_at() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let (_, _, column) = setup(&app, &token).await;
    let task_id = create_task(&app, &token, &column, json!({"title": "Idempotent done"})).await;
    let status_url = format!("/api/v1/task/tasks/{task_id}/status");

    let first = request(
        &app.app,
        "POST",
        &status_url,
        Some(&token),
        Some(&json!({"status": "done"})),
    )
    .await
    .expect(StatusCode::OK);
    assert!(!first["completedAt"].is_null());

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let second = request(
        &app.app,
        "POST",
        &status_url,
        Some(&token),
        Some(&json!({"status": "done"})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(second["completedAt"], first["completedAt"]);
}

#[tokio::test]
async fn issue3_undo_move_restores_column_and_status() {
    let app = spawn().await;
    let token = issue_token(&app, Uuid::now_v7());
    let (_, board, column) = setup(&app, &token).await;
    let cols = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/columns"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    let done = cols[2]["id"].as_str().unwrap();

    let task_id = create_task(&app, &token, &column, json!({"title": "Undo move"})).await;
    let moved = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{task_id}/move"),
        Some(&token),
        Some(&json!({"columnId": done})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(moved["columnId"], done);
    assert_eq!(moved["status"], "done");
    assert!(!moved["completedAt"].is_null());

    let changes = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/tasks/{task_id}/changes"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(changes[0]["action"], "move");
    let change_id = changes[0]["id"].as_str().unwrap();

    let undone = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/changes/{change_id}/undo"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(undone["columnId"], column);
    assert_eq!(undone["status"], "active");
    assert!(undone["completedAt"].is_null());

    let detail = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/tasks/{task_id}"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(detail["columnId"], column);
    assert_eq!(detail["status"], "active");
    assert!(detail["completedAt"].is_null());
}
