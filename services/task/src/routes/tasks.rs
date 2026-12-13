use super::*;

/// `POST /tasks/{id}/archive`：归档卡片。
pub async fn archive_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    repo::archive_task(&state.db, &model, state.now(), true).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /tasks/{id}/restore`：恢复归档卡片。
pub async fn restore_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    repo::archive_task(&state.db, &model, state.now(), false).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 创建任务请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskRequest {
    /// 列（`/columns/{id}/tasks` 通道可省略）。
    pub column_id: Option<Uuid>,
    /// 标题。
    pub title: String,
    /// 描述。
    pub description_md: Option<String>,
    /// 负责人（单人选，兼容）。
    pub assignee_id: Option<Uuid>,
    /// 负责人列表（多人）。
    pub assignee_ids: Option<Vec<Uuid>>,
    /// 优先级。
    pub priority: Option<String>,
    /// 截止时间（RFC3339）。
    pub due_at: Option<DateTime<Utc>>,
    /// 开始时间（RFC3339）。
    pub start_at: Option<DateTime<Utc>>,
    /// 关联活动。
    pub event_id: Option<Uuid>,
}

/// `POST /projects/{id}/tasks`。
pub async fn create_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(input): Json<CreateTaskRequest>,
) -> Result<(StatusCode, Json<TaskDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_member(&state.db, project_id, user_id).await?;
    let column_id = input.column_id.ok_or_else(|| {
        AppError::unprocessable(
            "TASK_VALIDATION",
            "缺少 columnId",
            vec![FieldError::new("columnId", "不能为空")],
        )
    })?;
    let column = repo::find_column(&state.db, column_id)
        .await?
        .filter(|column| column.project_id == project_id)
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    create_task_core(&state, user_id, project_id, column, input).await
}

/// `POST /columns/{id}/tasks`：按列创建任务（项目由列推导）。
pub async fn create_task_in_column(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(column_id): Path<Uuid>,
    Json(input): Json<CreateTaskRequest>,
) -> Result<(StatusCode, Json<TaskDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let column = repo::find_column(&state.db, column_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    let board = repo::find_board(&state.db, column.board_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_BOARD_NOT_FOUND", "看板不存在"))?;
    ensure_board_editor(&state, &board, user_id).await?;
    create_task_core(&state, user_id, column.project_id, column, input).await
}

pub(super) async fn create_task_core(
    state: &SharedState,
    user_id: Uuid,
    project_id: Uuid,
    column: column::Model,
    input: CreateTaskRequest,
) -> Result<(StatusCode, Json<TaskDto>), AppError> {
    if let Some(limit) = column.wip_limit {
        let count = repo::column_active_task_count(&state.db, column.id).await?;
        if count >= limit as u64 {
            return Err(AppError::unprocessable(
                "TASK_WIP_LIMIT",
                format!("「{}」已达 WIP 上限 {limit}", column.name),
                vec![FieldError::new("columnId", "目标列已满")],
            ));
        }
    }
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 255 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "标题需为 1 ~ 255 字符",
            vec![FieldError::new("title", "非法")],
        ));
    }
    let priority = input.priority.unwrap_or_else(|| "normal".to_string());
    if !["low", "normal", "high", "urgent"].contains(&priority.as_str()) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "优先级不合法",
            vec![FieldError::new("priority", "仅支持 low/normal/high/urgent")],
        ));
    }
    let mut assignees = input.assignee_ids.unwrap_or_default();
    if assignees.is_empty() {
        assignees.extend(input.assignee_id);
    }
    let assignees: Vec<_> = repo::unique_assignees(&assignees).collect();
    let model = repo::create_task(
        &state.db,
        project_id,
        column.id,
        title,
        input.description_md.as_deref().unwrap_or(""),
        assignees.first().copied(),
        &priority,
        input.due_at,
        input.start_at,
        user_id,
        state.now(),
    )
    .await?;
    let mut model = model;
    if let Some(event_id) = input.event_id {
        model = repo::set_task_event(&state.db, &model, Some(event_id)).await?;
    }
    if !assignees.is_empty() {
        repo::set_task_assignees(&state.db, model.id, &assignees, state.now()).await?;
    }
    for assignee in &assignees {
        if *assignee != user_id {
            enqueue_event(
                state,
                "task.assigned",
                user_id,
                vec![*assignee],
                model.id,
                "有新任务指派给你",
                &model.title,
                "high",
            )
            .await;
        }
    }
    if let Some(board) = repo::find_board(&state.db, column.board_id).await? {
        run_automations(state, &board, &model, "task.created", user_id).await;
    }
    Ok((StatusCode::CREATED, Json(task_dto(state, &model).await?)))
}

/// 更新任务请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTaskRequest {
    /// 标题。
    pub title: Option<String>,
    /// 描述。
    pub description_md: Option<String>,
    /// 负责人（null 表示清空）。
    #[serde(default, deserialize_with = "double_option")]
    pub assignee_id: Option<Option<Uuid>>,
    /// 负责人列表（覆盖式；空数组表示清空）。
    pub assignee_ids: Option<Vec<Uuid>>,
    /// 优先级。
    pub priority: Option<String>,
    /// 截止时间（null 表示清空）。
    #[serde(default, deserialize_with = "double_option")]
    pub due_at: Option<Option<DateTime<Utc>>>,
    /// 开始时间（null 表示清空）。
    #[serde(default, deserialize_with = "double_option")]
    pub start_at: Option<Option<DateTime<Utc>>>,
    /// 预估工时（分钟，null 清除）。
    #[serde(default, deserialize_with = "double_option")]
    pub estimated_minutes: Option<Option<i32>>,
    /// 关联活动（null 解绑）。
    #[serde(default, deserialize_with = "double_option")]
    pub event_id: Option<Option<Uuid>>,
}

/// `PATCH /tasks/{id}`。
pub async fn update_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
    Json(input): Json<UpdateTaskRequest>,
) -> Result<Json<TaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    if let Some(priority) = input.priority.as_deref() {
        if !["low", "normal", "high", "urgent"].contains(&priority) {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "优先级不合法",
                vec![FieldError::new("priority", "非法")],
            ));
        }
    }
    let before_snapshot = task_snapshot(&state, &model).await?;
    let old_assignees = repo::list_task_assignees(&state.db, model.id).await?;
    let legacy_old: Vec<Uuid> = if old_assignees.is_empty() {
        model.assignee_id.into_iter().collect()
    } else {
        old_assignees
    };
    let mut replaced: Option<Vec<Uuid>> = None;
    let assignee_field = if let Some(list) = input.assignee_ids {
        let list: Vec<_> = repo::unique_assignees(&list).collect();
        let first = list.first().copied();
        replaced = Some(list);
        Some(first)
    } else {
        input.assignee_id
    };
    if let Some(estimated) = input.estimated_minutes {
        if estimated.is_some_and(|value| !(1..=14400).contains(&value)) {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "预估工时需为 1 ~ 14400 分钟",
                vec![FieldError::new("estimatedMinutes", "1 ~ 14400")],
            ));
        }
    }
    let updated = repo::update_task(
        &state.db,
        &model,
        input.title,
        input.description_md,
        assignee_field,
        input.priority,
        input.due_at,
        input.start_at,
        state.now(),
    )
    .await?;
    let mut updated = updated;
    if let Some(estimated) = input.estimated_minutes {
        updated = repo::set_task_estimate(&state.db, &updated, estimated).await?;
    }
    if let Some(event_id) = input.event_id {
        updated = repo::set_task_event(&state.db, &updated, event_id).await?;
    }
    if let Some(list) = replaced {
        repo::set_task_assignees(&state.db, updated.id, &list, state.now()).await?;
        for assignee in &list {
            if *assignee != user_id && !legacy_old.contains(assignee) {
                enqueue_event(
                    &state,
                    "task.assigned",
                    user_id,
                    vec![*assignee],
                    updated.id,
                    "有新任务指派给你",
                    &updated.title,
                    "high",
                )
                .await;
            }
        }
    } else if let Some(Some(assignee)) = input.assignee_id {
        repo::set_task_assignees(&state.db, updated.id, &[assignee], state.now()).await?;
        if assignee != user_id && !legacy_old.contains(&assignee) {
            enqueue_event(
                &state,
                "task.assigned",
                user_id,
                vec![assignee],
                updated.id,
                "有新任务指派给你",
                &updated.title,
                "high",
            )
            .await;
        }
    } else if matches!(input.assignee_id, Some(None)) {
        repo::set_task_assignees(&state.db, updated.id, &[], state.now()).await?;
    }
    let after_snapshot = task_snapshot(&state, &updated).await?;
    let _ = club_bus::audit::record(
        &state.db,
        "task",
        &updated.id.to_string(),
        "update",
        Some(before_snapshot),
        Some(after_snapshot),
        Some(user_id),
        state.now(),
    )
    .await;
    Ok(Json(task_dto(&state, &updated).await?))
}

/// 更新任务状态请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTaskStatusRequest {
    /// active / done / terminated。
    pub status: String,
}

/// `POST /tasks/{id}/status`。
pub async fn update_task_status(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
    Json(input): Json<UpdateTaskStatusRequest>,
) -> Result<Json<TaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    if !["active", "done", "terminated"].contains(&input.status.as_str()) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "状态不合法",
            vec![FieldError::new("status", "仅支持 active/done/terminated")],
        ));
    }
    let model = load_task_for_member(&state, user_id, task_id).await?;
    let before_snapshot = task_snapshot(&state, &model).await?;
    let updated = repo::update_task_status(&state.db, &model, &input.status, state.now()).await?;
    finish_transition(
        &state,
        user_id,
        &model.status,
        &updated,
        before_snapshot,
        "status",
    )
    .await
}

async fn finish_transition(
    state: &SharedState,
    user_id: Uuid,
    old_status: &str,
    updated: &task::Model,
    before_snapshot: Value,
    action: &str,
) -> Result<Json<TaskDto>, AppError> {
    let after_snapshot = task_snapshot(state, updated).await?;
    let _ = club_bus::audit::record(
        &state.db,
        "task",
        &updated.id.to_string(),
        action,
        Some(before_snapshot),
        Some(after_snapshot),
        Some(user_id),
        state.now(),
    )
    .await;
    if old_status == updated.status {
        return Ok(Json(task_dto(state, updated).await?));
    }
    if updated.status == "done" {
        let board = board_of_task(state, updated).await?;
        run_automations(state, &board, updated, "task.completed", user_id).await;
    }
    if matches!(updated.status.as_str(), "done" | "terminated") {
        let mut targets = repo::list_task_assignees(&state.db, updated.id).await?;
        if targets.is_empty() {
            targets.extend(updated.assignee_id);
        }
        targets.retain(|id| *id != user_id);
        if !targets.is_empty() {
            let event_type = if updated.status == "done" {
                "task.completed"
            } else {
                "task.terminated"
            };
            enqueue_event(
                state,
                event_type,
                user_id,
                targets,
                updated.id,
                "任务状态更新",
                &updated.title,
                "normal",
            )
            .await;
        }
    }
    Ok(Json(task_dto(state, updated).await?))
}

/// `POST /tasks/{id}/claim`：认领任务（把自己加入负责人）。
pub async fn claim_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<Json<TaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    let mut assignees = repo::list_task_assignees(&state.db, model.id).await?;
    if assignees.is_empty() {
        assignees.extend(model.assignee_id);
    }
    if !assignees.contains(&user_id) {
        assignees.push(user_id);
    }
    repo::set_task_assignees(&state.db, model.id, &assignees, state.now()).await?;
    let first = assignees.first().copied();
    let updated = repo::update_task(
        &state.db,
        &model,
        None,
        None,
        Some(first),
        None,
        None,
        None,
        state.now(),
    )
    .await?;
    Ok(Json(task_dto(&state, &updated).await?))
}

/// `DELETE /tasks/{id}`。
pub async fn delete_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    let before_snapshot = task_snapshot(&state, &model).await?;
    repo::delete_task(&state.db, model.id).await?;
    let _ = club_bus::audit::record(
        &state.db,
        "task",
        &model.id.to_string(),
        "delete",
        Some(before_snapshot),
        None,
        Some(user_id),
        state.now(),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// 移动任务请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveTaskRequest {
    /// 目标列。
    pub column_id: Uuid,
}

/// `POST /tasks/{id}/move`。
pub async fn move_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
    Json(input): Json<MoveTaskRequest>,
) -> Result<Json<TaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    let target = repo::find_column(&state.db, input.column_id)
        .await?
        .filter(|column| column.project_id == model.project_id)
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    if model.column_id != target.id {
        if let Some(limit) = target.wip_limit {
            let count = repo::column_active_task_count(&state.db, target.id).await?;
            if count >= limit as u64 {
                return Err(AppError::unprocessable(
                    "TASK_WIP_LIMIT",
                    format!("「{}」已达 WIP 上限 {limit}", target.name),
                    vec![FieldError::new("columnId", "目标列已满")],
                ));
            }
        }
    }
    let before_snapshot = task_snapshot(&state, &model).await?;
    let moved = repo::move_task(&state.db, &model, &target, state.now()).await?;
    finish_transition(
        &state,
        user_id,
        &model.status,
        &moved,
        before_snapshot,
        "move",
    )
    .await
}
