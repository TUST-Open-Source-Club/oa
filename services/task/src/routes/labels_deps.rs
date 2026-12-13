use super::*;

/// 标签 DTO。
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LabelDto {
    /// ID。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 颜色。
    pub color: String,
}

impl From<&label::Model> for LabelDto {
    fn from(model: &label::Model) -> Self {
        Self {
            id: model.id.to_string(),
            name: model.name.clone(),
            color: model.color.clone(),
        }
    }
}

/// 校验颜色格式（#rrggbb）。
fn valid_color(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

/// `GET /boards/{id}/labels`：看板标签。
pub async fn list_labels(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Vec<LabelDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let labels = repo::list_labels(&state.db, board_id).await?;
    Ok(Json(labels.iter().map(LabelDto::from).collect()))
}

/// 标签请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelRequest {
    /// 名称。
    pub name: String,
    /// 颜色（#rrggbb）。
    pub color: String,
}

/// `POST /boards/{id}/labels`：新建标签（管理员）。
pub async fn create_label(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Json(input): Json<LabelRequest>,
) -> Result<(StatusCode, Json<LabelDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_admin(&state.db, board.project_id, user_id).await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 32 || !valid_color(&input.color) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "标签名称或颜色不合法",
            vec![FieldError::new("name/color", "名称 1~32 字，颜色 #rrggbb")],
        ));
    }
    let model = repo::create_label(&state.db, board_id, name, &input.color, state.now()).await?;
    Ok((StatusCode::CREATED, Json(LabelDto::from(&model))))
}

/// `PATCH /labels/{id}`：更新标签。
pub async fn update_label(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(label_id): Path<Uuid>,
    Json(input): Json<LabelRequest>,
) -> Result<Json<LabelDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let label = repo::find_label(&state.db, label_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_LABEL_NOT_FOUND", "标签不存在"))?;
    let board = load_board(&state, label.board_id).await?;
    repo::ensure_admin(&state.db, board.project_id, user_id).await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 32 || !valid_color(&input.color) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "标签名称或颜色不合法",
            vec![FieldError::new("name/color", "名称 1~32 字，颜色 #rrggbb")],
        ));
    }
    let updated = repo::update_label(&state.db, &label, name, &input.color).await?;
    Ok(Json(LabelDto::from(&updated)))
}

/// `DELETE /labels/{id}`：删除标签。
pub async fn delete_label(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(label_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let label = repo::find_label(&state.db, label_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_LABEL_NOT_FOUND", "标签不存在"))?;
    let board = load_board(&state, label.board_id).await?;
    repo::ensure_admin(&state.db, board.project_id, user_id).await?;
    repo::delete_label(&state.db, label_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /tasks/{id}/labels/{label_id}`：给卡片打标签。
pub async fn attach_label(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path((task_id, label_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    let label = repo::find_label(&state.db, label_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_LABEL_NOT_FOUND", "标签不存在"))?;
    let column = repo::find_column(&state.db, model.column_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    if label.board_id != column.board_id {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "只能使用当前看板的标签",
            vec![FieldError::new("labelId", "标签不属于该看板")],
        ));
    }
    repo::attach_label(&state.db, task_id, label_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /tasks/{id}/labels/{label_id}`：取消卡片标签。
pub async fn detach_label(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path((task_id, label_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    load_task_for_member(&state, user_id, task_id).await?;
    repo::detach_label(&state.db, task_id, label_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /tasks/{id}/dependencies/{blocked_by_id}`：加依赖。
pub async fn add_dependency(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path((task_id, blocked_by_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let task = load_task_for_member(&state, user_id, task_id).await?;
    let board = board_of_task(&state, &task).await?;
    ensure_board_editor(&state, &board, user_id).await?;
    if task_id == blocked_by_id {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "不能依赖自己",
            vec![FieldError::new("blockedBy", "不能依赖自己")],
        ));
    }
    let blocker = repo::find_task(&state.db, blocked_by_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "前置任务不存在"))?;
    let blocker_board = board_of_task(&state, &blocker).await?;
    if blocker_board.id != board.id {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "只能依赖同看板的任务",
            vec![FieldError::new("blockedBy", "跨看板任务")],
        ));
    }
    if repo::depends_on(&state.db, blocked_by_id, task_id).await? {
        return Err(AppError::unprocessable(
            "TASK_DEPENDENCY_CYCLE",
            "依赖关系不能成环",
            vec![FieldError::new("blockedBy", "形成环")],
        ));
    }
    repo::add_dependency(&state.db, task_id, blocked_by_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /tasks/{id}/dependencies/{blocked_by_id}`：移除依赖。
pub async fn remove_dependency(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path((task_id, blocked_by_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let task = load_task_for_member(&state, user_id, task_id).await?;
    let board = board_of_task(&state, &task).await?;
    ensure_board_editor(&state, &board, user_id).await?;
    repo::remove_dependency(&state.db, task_id, blocked_by_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 工时记录 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeEntryDto {
    /// ID。
    pub id: String,
    /// 记录人。
    pub user_id: String,
    /// 分钟。
    pub minutes: i32,
    /// 备注。
    pub note: String,
    /// 工作日期。
    pub spent_on: chrono::NaiveDate,
    /// 创建时间。
    pub created_at: DateTime<FixedOffset>,
}

impl From<&crate::entity::task_time_entry::Model> for TimeEntryDto {
    fn from(model: &crate::entity::task_time_entry::Model) -> Self {
        Self {
            id: model.id.to_string(),
            user_id: model.user_id.to_string(),
            minutes: model.minutes,
            note: model.note.clone(),
            spent_on: model.spent_on,
            created_at: model.created_at,
        }
    }
}

/// 记工时请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeEntryRequest {
    /// 分钟数。
    pub minutes: i32,
    /// 备注。
    #[serde(default)]
    pub note: String,
    /// 工作日期（默认今天）。
    pub spent_on: Option<chrono::NaiveDate>,
}

/// `GET /tasks/{id}/time-entries`：工时列表。
pub async fn list_time_entries(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<Json<Vec<TimeEntryDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    load_task_for_member(&state, user_id, task_id).await?;
    let rows = repo::list_time_entries(&state.db, task_id).await?;
    Ok(Json(rows.iter().map(TimeEntryDto::from).collect()))
}

/// `POST /tasks/{id}/time-entries`：登记工时。
pub async fn create_time_entry(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
    Json(input): Json<TimeEntryRequest>,
) -> Result<(StatusCode, Json<TimeEntryDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let task = load_task_for_member(&state, user_id, task_id).await?;
    let board = board_of_task(&state, &task).await?;
    ensure_board_editor(&state, &board, user_id).await?;
    if !(1..=1440).contains(&input.minutes) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "单条工时需为 1 ~ 1440 分钟",
            vec![FieldError::new("minutes", "1 ~ 1440")],
        ));
    }
    if input.note.chars().count() > 500 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "备注最多 500 字",
            vec![FieldError::new("note", "过长")],
        ));
    }
    let spent_on = input.spent_on.unwrap_or_else(|| state.now().date_naive());
    let model = repo::create_time_entry(
        &state.db,
        task_id,
        user_id,
        input.minutes,
        input.note.trim(),
        spent_on,
        state.now(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(TimeEntryDto::from(&model))))
}

/// `DELETE /time-entries/{id}`：删除工时（本人或看板管理员）。
pub async fn delete_time_entry(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(entry_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let entry = repo::find_time_entry(&state.db, entry_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_TIME_ENTRY_NOT_FOUND", "工时记录不存在"))?;
    let task = load_task_for_member(&state, user_id, entry.task_id).await?;
    let board = board_of_task(&state, &task).await?;
    if entry.user_id != user_id {
        ensure_board_admin(&state, &board, user_id).await?;
    } else {
        ensure_board_editor(&state, &board, user_id).await?;
    }
    repo::delete_time_entry(&state.db, entry_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
