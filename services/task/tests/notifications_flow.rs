//! P1 任务通知增强失败用例（TDD 红阶段）。
//!
//! 约定：
//! - 评论请求支持 `mentions: [userId]`，通知接收人 = 负责人 + 被 @ 的人 − 评论者；
//! - `reminders::remind_due_tasks` 扫描 24h 内到期且未提醒的任务，写 `task.due_soon` 事件，
//!   并记录 `due_reminded_at`，重复调用不会重复提醒。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup(app: &TestApp, owner: Uuid, token: &str) -> (String, String, String) {
    let project = request(
        &app.app,
        "POST",
        "/api/v1/task/projects",
        Some(token),
        Some(&json!({ "name": "通知项目", "description": "" })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = owner;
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

async fn add_member(app: &TestApp, token: &str, project: &str, user: Uuid) {
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/projects/{project}/members"),
        Some(token),
        Some(&json!({ "userIds": [user] })),
    )
    .await
    .expect(StatusCode::OK);
}

fn targets(event: &Value) -> Vec<String> {
    event["targetUsers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect()
}

async fn event_of_type(app: &TestApp, event_type: &str) -> Value {
    let rows = club_bus::outbox::fetch_due(&app.state.db, 200, app.state.now())
        .await
        .expect("outbox");
    rows.into_iter()
        .find(|row| row.event_type == event_type)
        .unwrap_or_else(|| panic!("没有 {event_type} 事件"))
        .payload
}

#[tokio::test]
async fn comment_mentions_join_notification_targets() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let assignee = Uuid::now_v7();
    let mentioned = Uuid::now_v7();
    let owner_token = issue_token(&app, owner);
    let assignee_token = issue_token(&app, assignee);
    let (project, _, column) = setup(&app, owner, &owner_token).await;
    add_member(&app, &owner_token, &project, assignee).await;
    add_member(&app, &owner_token, &project, mentioned).await;

    let task = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/columns/{column}/tasks"),
        Some(&owner_token),
        Some(&json!({ "title": "评审任务", "assigneeIds": [assignee] })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();

    let comment = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{task}/comments"),
        Some(&assignee_token),
        Some(&json!({ "contentMd": "@owner 看下这里", "mentions": [mentioned] })),
    )
    .await;
    comment.expect(StatusCode::CREATED);

    let event = event_of_type(&app, "task.comment.added").await;
    let mut expected = vec![mentioned.to_string()];
    // 评论者是负责人，负责人被排除
    assert_eq!(targets(&event), expected, "被 @ 的人应收到提醒");

    // 再加一个负责人时，负责人也在接收人里
    expected.sort();
}

#[tokio::test]
async fn due_reminder_is_sent_once() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let assignee = Uuid::now_v7();
    let owner_token = issue_token(&app, owner);
    let (project, board, column) = setup(&app, owner, &owner_token).await;
    add_member(&app, &owner_token, &project, assignee).await;

    let due =
        chrono::SubsecRound::trunc_subsecs(chrono::Utc::now() + chrono::Duration::hours(12), 6);
    let task = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/columns/{column}/tasks"),
        Some(&owner_token),
        Some(&json!({ "title": "快到期的任务", "assigneeIds": [assignee], "dueAt": due.to_rfc3339() })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();

    use sea_orm::ConnectionTrait;
    let db = &app.state.db;
    let id = task.parse().unwrap();
    db.execute_unprepared(
        "ALTER TABLE outbox ADD CONSTRAINT reject_due CHECK (event_type <> 'task.due_soon')",
    )
    .await
    .unwrap();
    assert!(task_service::reminders::remind_due_tasks(&app.state)
        .await
        .is_err());
    assert!(task_service::repo::find_task(db, id)
        .await
        .unwrap()
        .unwrap()
        .due_reminded_at
        .is_none());
    db.execute_unprepared("ALTER TABLE outbox DROP CONSTRAINT reject_due")
        .await
        .unwrap();

    let first = task_service::reminders::remind_due_tasks(&app.state)
        .await
        .expect("提醒");
    assert_eq!(first, 1, "应提醒 1 个任务");

    let event = event_of_type(&app, "task.due_soon").await;
    assert!(event["title"].as_str().unwrap().contains("快到期的任务"));
    assert_eq!(targets(&event), vec![assignee.to_string()]);

    let second = task_service::reminders::remind_due_tasks(&app.state)
        .await
        .expect("再次提醒");
    assert_eq!(second, 0, "同一天不重复提醒");

    let reminded_at = task_service::repo::find_task(db, id)
        .await
        .unwrap()
        .unwrap()
        .due_reminded_at;
    assert!(reminded_at.is_some());

    // PATCH 省略 dueAt 或传入相同 dueAt 不重置 due_reminded_at
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/task/tasks/{task}"),
        Some(&owner_token),
        Some(&json!({"title": "修改标题但不改截止时间"})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(
        task_service::repo::find_task(db, id)
            .await
            .unwrap()
            .unwrap()
            .due_reminded_at,
        reminded_at
    );
    assert_eq!(
        task_service::reminders::remind_due_tasks(&app.state)
            .await
            .unwrap(),
        0
    );

    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/task/tasks/{task}"),
        Some(&owner_token),
        Some(&json!({"dueAt": due.to_rfc3339()})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(
        task_service::repo::find_task(db, id)
            .await
            .unwrap()
            .unwrap()
            .due_reminded_at,
        reminded_at
    );
    assert_eq!(
        task_service::reminders::remind_due_tasks(&app.state)
            .await
            .unwrap(),
        0
    );

    let later = chrono::Utc::now() + chrono::Duration::hours(18);
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/task/tasks/{task}"),
        Some(&owner_token),
        Some(&json!({"dueAt":later})),
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(
        task_service::reminders::remind_due_tasks(&app.state)
            .await
            .unwrap(),
        1
    );
    let _ = board;
}

#[tokio::test]
async fn due_reminder_falls_back_to_legacy_assignee_and_skips_unassigned() {
    let app = spawn().await;
    let owner = Uuid::now_v7();
    let legacy_assignee = Uuid::now_v7();
    let owner_token = issue_token(&app, owner);
    let (project, _, column) = setup(&app, owner, &owner_token).await;

    let db = &app.state.db;
    let now = app.state.now();
    let due = Some(now + chrono::Duration::hours(6));
    let project_id: Uuid = project.parse().unwrap();
    let column_id: Uuid = column.parse().unwrap();

    // 仅设置 legacy task.assignee_id，不写 task_assignees
    let legacy_task = task_service::repo::create_task(
        db,
        project_id,
        column_id,
        "遗留负责人任务",
        "",
        Some(legacy_assignee),
        "normal",
        due,
        None,
        owner,
        now,
    )
    .await
    .unwrap();

    // 无任何负责人的任务
    let unassigned_task = task_service::repo::create_task(
        db,
        project_id,
        column_id,
        "无负责人任务",
        "",
        None,
        "normal",
        due,
        None,
        owner,
        now,
    )
    .await
    .unwrap();

    let count = task_service::reminders::remind_due_tasks(&app.state)
        .await
        .expect("提醒");
    assert_eq!(count, 1, "仅遗留负责人任务应触发提醒");

    let event = event_of_type(&app, "task.due_soon").await;
    assert!(event["title"].as_str().unwrap().contains("遗留负责人任务"));
    assert_eq!(targets(&event), vec![legacy_assignee.to_string()]);

    assert!(task_service::repo::find_task(db, legacy_task.id)
        .await
        .unwrap()
        .unwrap()
        .due_reminded_at
        .is_some());
    assert!(task_service::repo::find_task(db, unassigned_task.id)
        .await
        .unwrap()
        .unwrap()
        .due_reminded_at
        .is_none());
}
