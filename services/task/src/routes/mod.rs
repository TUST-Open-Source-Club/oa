//! HTTP 路由。

mod attachments;
mod boards;
mod collaboration;
mod import_export;
mod labels_deps;
mod projects;
mod task_queries;
mod tasks;
mod templates_automations;

pub use attachments::*;
pub use boards::*;
pub use collaboration::*;
pub use import_export::*;
pub use labels_deps::*;
pub use projects::*;
pub use task_queries::*;
pub use tasks::*;
pub use templates_automations::*;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use club_auth_sdk::AuthUser;
use club_common::{new_id, AppError, FieldError};

use crate::entity::{board, column, comment, label, project, subtask, task, task_attachment};
use crate::repo;
use crate::state::SharedState;

/// 存活检查。
pub async fn healthz() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// 就绪检查。
pub async fn readyz(State(state): State<SharedState>) -> Json<Value> {
    match state.db.ping().await {
        Ok(_) => Json(json!({ "status": "ready", "database": "ok" })),
        Err(err) => {
            tracing::error!(error = %err, "数据库就绪检查失败");
            Json(json!({ "status": "degraded", "database": "error" }))
        }
    }
}

/// 用户 ID。
fn user_id_of(auth: &AuthUser) -> Result<Uuid, AppError> {
    auth.claims()
        .sub
        .parse()
        .map_err(|_| AppError::unauthorized("AUTH_INVALID_TOKEN", "访问令牌无效"))
}

/// 写入 outbox，非关键通知失败时记录日志。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn enqueue_event(
    state: &SharedState,
    event_type: &str,
    actor: Uuid,
    targets: Vec<Uuid>,
    task_id: Uuid,
    title: &str,
    body: &str,
    priority: &str,
) {
    if let Err(err) = enqueue_event_checked(
        state, event_type, actor, targets, task_id, title, body, priority,
    )
    .await
    {
        tracing::warn!(error = %err, "任务事件写入 outbox 失败");
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn enqueue_event_checked(
    state: &SharedState,
    event_type: &str,
    actor: Uuid,
    targets: Vec<Uuid>,
    task_id: Uuid,
    title: &str,
    body: &str,
    priority: &str,
) -> Result<(), AppError> {
    if targets.is_empty() {
        return Ok(());
    }
    let payload = json!({
        "id": Uuid::now_v7(),
        "type": event_type,
        "actorId": actor,
        "targetUsers": targets.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
        "resource": { "type": "task", "id": task_id, "url": format!("/tasks/{task_id}") },
        "title": title,
        "body": body,
        "priority": priority
    });
    club_bus::outbox::enqueue(&state.db, event_type, &payload, state.now()).await?;
    Ok(())
}

/// 有效看板角色（继承或覆盖）。
async fn effective_board_role(
    state: &SharedState,
    board: &board::Model,
    user_id: Uuid,
) -> Result<(crate::entity::project_member::Model, String), AppError> {
    let member = repo::ensure_member(&state.db, board.project_id, user_id).await?;
    if member.role == "admin" {
        return Ok((member, "admin".to_string()));
    }
    let role = match repo::find_board_override(&state.db, board.id, user_id).await? {
        Some(row) => row.role,
        None => "editor".to_string(),
    };
    Ok((member, role))
}

/// 校验可写（editor/admin）。
async fn ensure_board_editor(
    state: &SharedState,
    board: &board::Model,
    user_id: Uuid,
) -> Result<(), AppError> {
    let (_, role) = effective_board_role(state, board, user_id).await?;
    if role == "viewer" {
        return Err(AppError::forbidden("TASK_FORBIDDEN", "看板只读，无法修改"));
    }
    Ok(())
}

/// 校验看板管理员。
async fn ensure_board_admin(
    state: &SharedState,
    board: &board::Model,
    user_id: Uuid,
) -> Result<(), AppError> {
    let (_, role) = effective_board_role(state, board, user_id).await?;
    if role != "admin" {
        return Err(AppError::forbidden("TASK_FORBIDDEN", "仅看板管理员可操作"));
    }
    Ok(())
}

/// 任务所属看板。
async fn board_of_task(state: &SharedState, task: &task::Model) -> Result<board::Model, AppError> {
    let column = repo::find_column(&state.db, task.column_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    repo::find_board(&state.db, column.board_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_BOARD_NOT_FOUND", "看板不存在"))
}

/// 校验看板可访问，返回看板。
async fn load_board(state: &SharedState, board_id: Uuid) -> Result<board::Model, AppError> {
    repo::find_board(&state.db, board_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_BOARD_NOT_FOUND", "看板不存在"))
}

/// 加载任务并校验项目成员。
async fn load_task_for_member(
    state: &SharedState,
    user_id: Uuid,
    task_id: Uuid,
) -> Result<task::Model, AppError> {
    let model = load_task_including_archived(state, user_id, task_id).await?;
    if model.archived_at.is_some() {
        return Err(AppError::not_found("TASK_NOT_FOUND", "任务不存在"));
    }
    Ok(model)
}

async fn load_task_including_archived(
    state: &SharedState,
    user_id: Uuid,
    task_id: Uuid,
) -> Result<task::Model, AppError> {
    let model = repo::find_task(&state.db, task_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    repo::ensure_member(&state.db, model.project_id, user_id).await?;
    Ok(model)
}

/// 三态 JSON：字段缺省 = None，显式 null = Some(None)，有值 = Some(Some(v))。
fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// 校验项目管理员（项目成员中的 admin 或创建者）。
async fn ensure_project_admin(
    state: &SharedState,
    project: &project::Model,
    user_id: Uuid,
) -> Result<(), AppError> {
    if project.owner_id == user_id {
        return Ok(());
    }
    let member = repo::ensure_member(&state.db, project.id, user_id).await?;
    if member.role == "admin" {
        Ok(())
    } else {
        Err(AppError::forbidden(
            "TASK_FORBIDDEN",
            "仅项目管理员可执行该操作",
        ))
    }
}

/// `/api/v1/task` 路由。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/{id}/members", post(add_members))
        .route(
            "/projects/{id}",
            axum::routing::patch(update_project).delete(delete_project),
        )
        .route(
            "/projects/{id}/columns",
            get(list_columns).post(create_column),
        )
        .route("/projects/{id}/boards", get(list_boards).post(create_board))
        .route(
            "/boards/{id}",
            axum::routing::patch(rename_board).delete(delete_board),
        )
        .route(
            "/boards/{id}/columns",
            get(list_board_columns).post(create_board_column),
        )
        .route("/boards/{id}/tasks", get(list_board_tasks))
        .route("/boards/{id}/sync", get(board_sync))
        .route("/boards/{id}/burndown", get(board_burndown))
        .route("/boards/{id}/export", get(export_board))
        .route("/projects/{id}/import", post(import_board))
        .route(
            "/boards/{id}/automations",
            get(list_automations).post(create_automation),
        )
        .route(
            "/automations/{id}",
            axum::routing::delete(delete_automation),
        )
        .route(
            "/boards/{id}/templates",
            get(list_card_templates).post(create_card_template),
        )
        .route(
            "/templates/{id}",
            axum::routing::delete(delete_card_template),
        )
        .route(
            "/tasks/{id}/time-entries",
            get(list_time_entries).post(create_time_entry),
        )
        .route(
            "/time-entries/{id}",
            axum::routing::delete(delete_time_entry),
        )
        .route(
            "/tasks/{id}/dependencies/{blocked_by_id}",
            post(add_dependency).delete(remove_dependency),
        )
        .route(
            "/columns/{id}/tasks/from-template",
            post(create_task_from_template),
        )
        .route("/boards/{id}/archived-tasks", get(list_archived_tasks))
        .route("/tasks/{id}/archive", post(archive_task))
        .route("/tasks/{id}/restore", post(restore_task))
        .route(
            "/boards/{id}/members",
            get(list_board_members).post(set_board_member),
        )
        .route(
            "/boards/{id}/members/{user_id}",
            axum::routing::delete(delete_board_member),
        )
        .route("/boards/{id}/labels", get(list_labels).post(create_label))
        .route(
            "/labels/{id}",
            axum::routing::patch(update_label).delete(delete_label),
        )
        .route(
            "/tasks/{id}/labels/{label_id}",
            post(attach_label).delete(detach_label),
        )
        .route(
            "/columns/{id}",
            axum::routing::patch(update_column).delete(delete_column),
        )
        .route("/projects/{id}/tasks", get(list_tasks).post(create_task))
        .route("/columns/{id}/tasks", post(create_task_in_column))
        .route(
            "/tasks/{id}",
            get(get_task).patch(update_task).delete(delete_task),
        )
        .route("/tasks/{id}/status", post(update_task_status))
        .route("/tasks/{id}/claim", post(claim_task))
        .route("/tasks/{id}/changes", get(list_task_changes))
        .route("/changes/{id}/undo", post(undo_change))
        .route(
            "/tasks/{id}/attachments",
            get(list_attachments)
                .post(upload_attachment)
                .layer(axum::extract::DefaultBodyLimit::max(50 * 1024 * 1024)),
        )
        .route(
            "/tasks/{id}/attachments/{attachment_id}/download",
            get(download_attachment),
        )
        .route("/tasks/{id}/cover", post(set_cover).delete(clear_cover))
        .route("/attachments/{id}/file", get(public_attachment))
        .route(
            "/tasks/{id}/attachments/{attachment_id}",
            axum::routing::delete(delete_attachment),
        )
        .route("/tasks/{id}/move", post(move_task))
        .route(
            "/tasks/{id}/subtasks",
            get(list_subtasks).post(create_subtask),
        )
        .route("/subtasks/{id}", patch(toggle_subtask))
        .route(
            "/tasks/{id}/comments",
            get(list_comments).post(create_comment),
        )
        .route("/my/tasks", get(my_tasks))
}
