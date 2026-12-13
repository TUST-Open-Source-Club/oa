//! P1 看板增量同步失败用例（TDD 红阶段）。
//!
//! 约定：`GET /boards/{id}/sync?since=<rfc3339>` 返回该时间之后变更的任务
//! `{ serverTime, tasks }`，用于轮询增量刷新。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::json;
use uuid::Uuid;

async fn setup(app: &TestApp, token: &str) -> (String, String, String) {
    let project = request(
        &app.app,
        "POST",
        "/api/v1/task/projects",
        Some(token),
        Some(&json!({ "name": "同步项目", "description": "" })),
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

#[tokio::test]
async fn sync_returns_only_changed_tasks() {
    let app = spawn().await;
    let user = Uuid::now_v7();
    let token = issue_token(&app, user);
    let (_, board, column) = setup(&app, &token).await;

    let task = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/columns/{column}/tasks"),
        Some(&token),
        Some(&json!({ "title": "初始标题" })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 用「很早」的时间点取全量
    let early = "2020-01-01T00:00:00Z";
    let first = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/sync?since={early}"),
        Some(&token),
        None,
    )
    .await;
    let first = first.expect(StatusCode::OK);
    assert_eq!(first["tasks"].as_array().unwrap().len(), 1);
    assert!(first["serverTime"].as_str().is_some());

    for filter in [
        "q=missing".to_string(),
        "due=today".into(),
        format!("eventId={user}"),
        format!("assigneeId={user}"),
        format!("labelId={user}"),
    ] {
        let delta = request(
            &app.app,
            "GET",
            &format!("/api/v1/task/boards/{board}/sync?since={early}&{filter}"),
            Some(&token),
            None,
        )
        .await
        .expect(StatusCode::OK);
        assert_eq!(delta["tasks"], json!([]), "{filter}");
        assert_eq!(delta["removedIds"], json!([task]));
    }

    // 以当前 serverTime 为游标，先拿到空结果
    let cursor = first["serverTime"].as_str().unwrap().to_string();
    let idle = request(
        &app.app,
        "GET",
        &format!(
            "/api/v1/task/boards/{board}/sync?since={}",
            urlencoding(&cursor)
        ),
        Some(&token),
        None,
    )
    .await;
    assert!(idle.expect(StatusCode::OK)["tasks"]
        .as_array()
        .unwrap()
        .is_empty());

    // 更新标题后，增量能拿到
    request(
        &app.app,
        "PATCH",
        &format!("/api/v1/task/tasks/{task}"),
        Some(&token),
        Some(&json!({ "title": "新标题" })),
    )
    .await
    .expect(StatusCode::OK);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let changed = request(
        &app.app,
        "GET",
        &format!(
            "/api/v1/task/boards/{board}/sync?since={}",
            urlencoding(&cursor)
        ),
        Some(&token),
        None,
    )
    .await;
    let changed = changed.expect(StatusCode::OK);
    let tasks = changed["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["title"], "新标题");

    let other = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/columns/{column}/tasks"),
        Some(&token),
        Some(&json!({"title":"terminated"})),
    )
    .await
    .expect(StatusCode::CREATED);
    let other = other["id"].as_str().unwrap();
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{other}/status"),
        Some(&token),
        Some(&json!({"status":"terminated"})),
    )
    .await
    .expect(StatusCode::OK);

    // 归档和终止都要从增量视图移除。
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{task}/archive"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::NO_CONTENT);
    let after_archive = request(
        &app.app,
        "GET",
        &format!(
            "/api/v1/task/boards/{board}/sync?since={}",
            urlencoding(changed["serverTime"].as_str().unwrap())
        ),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    let mut removed = [task.as_str(), other];
    removed.sort_unstable();
    assert_eq!(after_archive["removedIds"], json!(removed));
    assert!(after_archive["tasks"].as_array().unwrap().is_empty());
}

/// 简单百分号编码（避免引入额外依赖）。
fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b':') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[tokio::test]
async fn sync_excludes_future_writes_and_tracks_label_changes() {
    use sea_orm::{ActiveModelTrait, Set};
    use task_service::{entity::task, repo};
    let app = spawn().await;
    let user = Uuid::now_v7();
    let token = issue_token(&app, user);
    let (project, board, column) = setup(&app, &token).await;
    let db = &app.state.db;
    let now = app.state.now();
    let model = repo::create_task(
        db,
        project.parse().unwrap(),
        column.parse().unwrap(),
        "test",
        "",
        None,
        "high",
        None,
        None,
        user,
        now,
    )
    .await
    .unwrap();
    let label = repo::create_label(db, board.parse().unwrap(), "sync", "#112233", now)
        .await
        .unwrap();
    let path = format!(
        "/api/v1/task/boards/{board}/sync?labelId={}&since=",
        label.id
    );
    repo::attach_label(db, model.id, label.id).await.unwrap();
    let first = request(
        &app.app,
        "GET",
        &format!("{path}2020-01-01T00:00:00Z"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(first["tasks"][0]["id"], json!(model.id));
    let cursor = urlencoding(first["serverTime"].as_str().unwrap());
    repo::detach_label(db, model.id, label.id).await.unwrap();
    let delta = request(
        &app.app,
        "GET",
        &format!("{path}{cursor}"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(delta["removedIds"], json!([model.id]));
    let mut future: task::ActiveModel = model.into();
    future.updated_at = Set((now + chrono::Duration::hours(1)).fixed_offset());
    future.update(db).await.unwrap();
    let delta = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board}/sync?since={cursor}"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(delta["tasks"], json!([]));
    assert_eq!(delta["removedIds"], json!([]));
}

#[tokio::test]
async fn sync_emits_removed_id_when_moved_across_boards() {
    let app = spawn().await;
    let user = Uuid::now_v7();
    let token = issue_token(&app, user);
    let (project, board1, col1) = setup(&app, &token).await;

    let board2 = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/projects/{project}/boards"),
        Some(&token),
        Some(&json!({ "name": "第二看板" })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let col2 = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/boards/{board2}/columns"),
        Some(&token),
        Some(&json!({ "name": "目标列" })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();

    let task = request(
        &app.app,
        "POST",
        &format!("/api/v1/task/columns/{col1}/tasks"),
        Some(&token),
        Some(&json!({ "title": "跨看板任务" })),
    )
    .await
    .expect(StatusCode::CREATED)["id"]
        .as_str()
        .unwrap()
        .to_string();

    let initial = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board1}/sync?since=2020-01-01T00:00:00Z"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(initial["tasks"].as_array().unwrap().len(), 1);
    let cursor = urlencoding(initial["serverTime"].as_str().unwrap());

    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    request(
        &app.app,
        "POST",
        &format!("/api/v1/task/tasks/{task}/move"),
        Some(&token),
        Some(&json!({ "columnId": col2 })),
    )
    .await
    .expect(StatusCode::OK);

    let source_delta = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board1}/sync?since={cursor}"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(source_delta["tasks"], json!([]));
    assert_eq!(source_delta["removedIds"], json!([task]));

    let target_delta = request(
        &app.app,
        "GET",
        &format!("/api/v1/task/boards/{board2}/sync?since={cursor}"),
        Some(&token),
        None,
    )
    .await
    .expect(StatusCode::OK);
    assert_eq!(target_delta["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(target_delta["tasks"][0]["id"], task);
    assert_eq!(target_delta["removedIds"], json!([]));
}
