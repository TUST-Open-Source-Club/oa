use super::*;

/// 任务快照（审计/撤销用）。
pub(super) async fn task_snapshot(
    state: &SharedState,
    model: &task::Model,
) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(task_dto(state, model).await?).map_err(AppError::internal)
}

/// 从快照解析可空时间（缺省 = None 不修改；null = 清空）。
fn snapshot_dt(snapshot: &serde_json::Value, key: &str) -> Option<Option<DateTime<Utc>>> {
    match snapshot.get(key) {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(
            DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|value| value.with_timezone(&Utc)),
        ),
        _ => None,
    }
}

/// 从快照解析负责人列表。
fn snapshot_assignees(snapshot: &serde_json::Value) -> Vec<Uuid> {
    snapshot
        .get("assigneeIds")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(|value| value.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /tasks/{id}/changes`：任务操作记录。
pub async fn list_task_changes(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<Json<Vec<club_bus::audit::ChangeEntry>>, AppError> {
    let user_id = user_id_of(&auth)?;
    load_task_for_member(&state, user_id, task_id).await?;
    let items = club_bus::audit::list_for(&state.db, "task", &task_id.to_string(), 50)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(items))
}

/// `POST /changes/{id}/undo`：撤销一次任务变更（删除类按快照重建）。
pub async fn undo_change(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(change_id): Path<Uuid>,
) -> Result<Json<TaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let entry = club_bus::audit::find(&state.db, change_id)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(|| AppError::not_found("TASK_CHANGE_NOT_FOUND", "变更记录不存在"))?;
    if entry.entity != "task" {
        return Err(AppError::unprocessable(
            "TASK_UNDO_UNSUPPORTED",
            "仅支持撤销任务变更",
            vec![],
        ));
    }
    let before = entry.before.clone().ok_or_else(|| {
        AppError::unprocessable("TASK_UNDO_UNSUPPORTED", "该记录不可撤销", vec![])
    })?;
    let now = state.now();
    let updated = if entry.action == "delete" {
        let project_id: Uuid = before
            .get("projectId")
            .and_then(serde_json::Value::as_str)
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| {
                AppError::unprocessable("TASK_UNDO_UNSUPPORTED", "快照缺少项目", vec![])
            })?;
        repo::ensure_member(&state.db, project_id, user_id).await?;
        let task_id = entry.entity_id.parse().map_err(AppError::internal)?;
        if let Some(model) = repo::find_task(&state.db, task_id).await? {
            if model.project_id != project_id {
                return Err(AppError::unprocessable(
                    "TASK_UNDO_UNSUPPORTED",
                    "快照项目不匹配",
                    vec![],
                ));
            }
            let board = board_of_task(&state, &model).await?;
            ensure_board_editor(&state, &board, user_id).await?;
            if model.archived_at.is_none() {
                return Err(AppError::unprocessable(
                    "TASK_UNDO_UNSUPPORTED",
                    "任务已处于活跃状态",
                    vec![],
                ));
            }
            repo::archive_task(&state.db, &model, now, false).await?
        } else {
            let column_id: Uuid = before
                .get("columnId")
                .and_then(serde_json::Value::as_str)
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| {
                    AppError::unprocessable("TASK_UNDO_UNSUPPORTED", "快照缺少 columnId", vec![])
                })?;
            let column = repo::find_column(&state.db, column_id)
                .await?
                .filter(|column| column.project_id == project_id)
                .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
            let board = load_board(&state, column.board_id).await?;
            ensure_board_editor(&state, &board, user_id).await?;
            let model = repo::restore_task(&state.db, &before, user_id, now).await?;
            repo::set_task_assignees(&state.db, model.id, &snapshot_assignees(&before), now)
                .await?;
            model
        }
    } else {
        let task_id: Uuid = entry.entity_id.parse().map_err(AppError::internal)?;
        let model = load_task_for_member(&state, user_id, task_id).await?;
        let board = board_of_task(&state, &model).await?;
        ensure_board_editor(&state, &board, user_id).await?;
        let assignees = snapshot_assignees(&before);
        let updated = repo::update_task(
            &state.db,
            &model,
            before
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            before
                .get("descriptionMd")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            Some(assignees.first().copied()),
            before
                .get("priority")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            snapshot_dt(&before, "dueAt"),
            snapshot_dt(&before, "startAt"),
            now,
        )
        .await?;
        repo::set_task_assignees(&state.db, updated.id, &assignees, now).await?;
        let status = before
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("active");
        repo::update_task_status(&state.db, &updated, status, now).await?
    };
    let snapshot = task_snapshot(&state, &updated).await?;
    let _ = club_bus::audit::record(
        &state.db,
        "task",
        &updated.id.to_string(),
        "undo",
        Some(snapshot.clone()),
        None,
        Some(user_id),
        now,
    )
    .await;
    Ok(Json(task_dto(&state, &updated).await?))
}

/// 子任务 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtaskDto {
    /// ID。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 是否完成。
    pub done: bool,
}

impl From<&subtask::Model> for SubtaskDto {
    fn from(model: &subtask::Model) -> Self {
        Self {
            id: model.id.to_string(),
            title: model.title.clone(),
            done: model.done,
        }
    }
}

/// 创建子任务请求。
#[derive(Debug, Deserialize)]
pub struct CreateSubtaskRequest {
    /// 标题。
    pub title: String,
}

/// `GET /tasks/{id}/subtasks`。
pub async fn list_subtasks(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<Json<Vec<SubtaskDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    load_task_for_member(&state, user_id, task_id).await?;
    let items = repo::list_subtasks(&state.db, task_id).await?;
    Ok(Json(items.iter().map(SubtaskDto::from).collect()))
}

/// `POST /tasks/{id}/subtasks`。
pub async fn create_subtask(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
    Json(input): Json<CreateSubtaskRequest>,
) -> Result<(StatusCode, Json<SubtaskDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    load_task_for_member(&state, user_id, task_id).await?;
    let title = input.title.trim();
    if title.is_empty() {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "子任务标题不能为空",
            vec![FieldError::new("title", "不能为空")],
        ));
    }
    let model = repo::create_subtask(&state.db, task_id, title, state.now()).await?;
    Ok((StatusCode::CREATED, Json(SubtaskDto::from(&model))))
}

/// 切换子任务请求。
#[derive(Debug, Deserialize)]
pub struct ToggleSubtaskRequest {
    /// 是否完成。
    pub done: bool,
}

/// `PATCH /subtasks/{id}`。
pub async fn toggle_subtask(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(subtask_id): Path<Uuid>,
    Json(input): Json<ToggleSubtaskRequest>,
) -> Result<Json<SubtaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = subtask::Entity::find_by_id(subtask_id)
        .one(&state.db)
        .await
        .map_err(repo::map_db_err)?
        .ok_or_else(|| AppError::not_found("TASK_SUBTASK_NOT_FOUND", "子任务不存在"))?;
    load_task_for_member(&state, user_id, model.task_id).await?;
    let updated = repo::set_subtask_done(&state.db, &model, input.done).await?;
    Ok(Json(SubtaskDto::from(&updated)))
}

/// 评论 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentDto {
    /// ID。
    pub id: String,
    /// 作者。
    pub author_id: String,
    /// 内容。
    pub content_md: String,
    /// 时间。
    pub created_at: DateTime<FixedOffset>,
}

impl From<&comment::Model> for CommentDto {
    fn from(model: &comment::Model) -> Self {
        Self {
            id: model.id.to_string(),
            author_id: model.author_id.to_string(),
            content_md: model.content_md.clone(),
            created_at: model.created_at,
        }
    }
}

/// 创建评论请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateCommentRequest {
    /// 内容。
    pub content_md: String,
    /// `@` 的用户。
    #[serde(default)]
    pub mentions: Vec<Uuid>,
}

/// `GET /tasks/{id}/comments`。
pub async fn list_comments(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<Json<Vec<CommentDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    load_task_for_member(&state, user_id, task_id).await?;
    let items = repo::list_comments(&state.db, task_id).await?;
    Ok(Json(items.iter().map(CommentDto::from).collect()))
}

/// `POST /tasks/{id}/comments`。
pub async fn create_comment(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
    Json(input): Json<CreateCommentRequest>,
) -> Result<(StatusCode, Json<CommentDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    let content = input.content_md.trim();
    if content.is_empty() || content.chars().count() > 4096 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "评论内容需为 1 ~ 4096 字符",
            vec![FieldError::new("contentMd", "非法")],
        ));
    }
    let comment = repo::create_comment(&state.db, task_id, user_id, content, state.now()).await?;
    let mut targets = repo::effective_task_assignees(&state.db, &model).await?;
    targets.extend(input.mentions.iter().copied());
    targets.retain(|id| *id != user_id);
    targets.sort();
    targets.dedup();
    enqueue_event(
        &state,
        "task.comment.added",
        user_id,
        targets,
        task_id,
        "任务有新评论",
        &model.title,
        "normal",
    )
    .await;
    Ok((StatusCode::CREATED, Json(CommentDto::from(&comment))))
}
