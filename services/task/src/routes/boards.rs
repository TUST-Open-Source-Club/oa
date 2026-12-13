use super::*;

/// 看板列 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDto {
    /// ID。
    pub id: String,
    /// 所属看板。
    pub board_id: String,
    /// 名称。
    pub name: String,
    /// 排序。
    pub position: i64,
    /// 是否完成列。
    pub is_done: bool,
    /// WIP 上限。
    pub wip_limit: Option<i32>,
}

impl From<&column::Model> for ColumnDto {
    fn from(model: &column::Model) -> Self {
        Self {
            id: model.id.to_string(),
            board_id: model.board_id.to_string(),
            name: model.name.clone(),
            position: model.position,
            is_done: model.is_done,
            wip_limit: model.wip_limit,
        }
    }
}

/// 更新列请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateColumnRequest {
    /// 名称。
    pub name: Option<String>,
    /// WIP 上限（null 清除）。
    #[serde(default, deserialize_with = "double_option")]
    pub wip_limit: Option<Option<i32>>,
}

/// `PATCH /columns/{id}`：改名/设置 WIP 上限（编辑者）。
pub async fn update_column(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(column_id): Path<Uuid>,
    Json(input): Json<UpdateColumnRequest>,
) -> Result<Json<ColumnDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let mut column = repo::find_column(&state.db, column_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    let board = repo::find_board(&state.db, column.board_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_BOARD_NOT_FOUND", "看板不存在"))?;
    ensure_board_editor(&state, &board, user_id).await?;
    if let Some(name) = input.name.as_deref() {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "列名称不合法",
                vec![FieldError::new("name", "1 ~ 64 字符")],
            ));
        }
        column = repo::rename_column(&state.db, &column, name).await?;
    }
    if let Some(wip_limit) = input.wip_limit {
        if wip_limit.is_some_and(|value| !(1..=99).contains(&value)) {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "WIP 上限需为 1 ~ 99",
                vec![FieldError::new("wipLimit", "1 ~ 99")],
            ));
        }
        column = repo::set_column_wip(&state.db, &column, wip_limit).await?;
    }
    Ok(Json(ColumnDto::from(&column)))
}

/// `DELETE /columns/{id}`：删除空列（管理员）。
pub async fn delete_column(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(column_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let column = repo::find_column(&state.db, column_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    repo::ensure_admin(&state.db, column.project_id, user_id).await?;
    if repo::column_task_count(&state.db, column_id).await? > 0 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "列里还有任务，无法删除",
            vec![FieldError::new("columnId", "请先移走任务")],
        ));
    }
    repo::delete_column(&state.db, column_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 与看板任务列表共享筛选参数。
pub type SyncQuery = BoardTaskQuery;

/// `GET /boards/{id}/sync?since=`：看板增量同步（轮询）。
pub async fn board_sync(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Query(query): Query<SyncQuery>,
) -> Result<Json<Value>, AppError> {
    let server_time = state.now();
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let since = match query.since.as_deref() {
        Some(raw) => chrono::DateTime::parse_from_rfc3339(raw)
            .map(|value| value.with_timezone(&chrono::Utc))
            .map_err(|_| {
                AppError::unprocessable(
                    "TASK_VALIDATION",
                    "since 不是合法时间",
                    vec![FieldError::new("since", "使用 RFC3339")],
                )
            })?,
        None => server_time - chrono::Duration::seconds(30),
    };
    let (tasks, removed_ids) = repo::list_tasks_updated_since(
        &state.db,
        board.project_id,
        board_id,
        since,
        server_time,
        &query.into(),
    )
    .await?;
    let mut dtos = Vec::with_capacity(tasks.len());
    for model in &tasks {
        dtos.push(task_dto(&state, model).await?);
    }
    Ok(Json(json!({
        "serverTime": server_time.to_rfc3339(),
        "removedIds": removed_ids,
        "tasks": dtos,
    })))
}

/// `GET /boards/{id}/members`：看板成员与有效角色。
pub async fn list_board_members(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let members = repo::list_project_members(&state.db, board.project_id).await?;
    let overrides = repo::list_board_overrides(&state.db, board_id).await?;
    let items: Vec<Value> = members
        .iter()
        .map(|member| {
            let overridden = overrides.iter().find(|row| row.user_id == member.user_id);
            let role = if member.role == "admin" {
                "admin"
            } else {
                overridden.map(|row| row.role.as_str()).unwrap_or("editor")
            };
            json!({
                "userId": member.user_id,
                "role": role,
                "inherited": overridden.is_none(),
            })
        })
        .collect();
    Ok(Json(json!(items)))
}

/// 燃尽参数。
#[derive(Debug, Deserialize)]
pub struct BurndownQuery {
    /// 天数（默认 14，最大 90）。
    pub days: Option<u32>,
}

/// `GET /boards/{id}/burndown`：燃尽数据。
pub async fn board_burndown(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Query(query): Query<BurndownQuery>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let days = query.days.unwrap_or(14).clamp(1, 90);
    let points = repo::burndown_points(&state.db, board_id, days, state.now()).await?;
    let rows: Vec<Value> = points
        .iter()
        .map(|(date, remaining)| json!({ "date": date.to_string(), "remainingMinutes": remaining }))
        .collect();
    Ok(Json(json!({ "days": rows })))
}

/// 看板成员请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardMemberRequest {
    /// 用户。
    pub user_id: Uuid,
    /// editor / viewer / admin。
    pub role: String,
}

/// `POST /boards/{id}/members`：设置看板角色覆盖。
pub async fn set_board_member(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Json(input): Json<BoardMemberRequest>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_admin(&state, &board, user_id).await?;
    if !["admin", "editor", "viewer"].contains(&input.role.as_str()) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "看板角色不合法",
            vec![FieldError::new("role", "仅支持 admin/editor/viewer")],
        ));
    }
    repo::ensure_member(&state.db, board.project_id, input.user_id)
        .await
        .map_err(|_| AppError::not_found("TASK_MEMBER_NOT_FOUND", "目标不是项目成员"))?;
    let row =
        repo::upsert_board_member(&state.db, board_id, input.user_id, &input.role, state.now())
            .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "userId": row.user_id, "role": row.role })),
    ))
}

/// `DELETE /boards/{id}/members/{user_id}`：删除覆盖（回到继承）。
pub async fn delete_board_member(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path((board_id, target_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_admin(&state, &board, user_id).await?;
    repo::delete_board_member(&state.db, board_id, target_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 看板 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardDto {
    /// ID。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 排序。
    pub position: i64,
    /// 泳道：none / assignee / label。
    pub swimlane: String,
}

impl From<&board::Model> for BoardDto {
    fn from(model: &board::Model) -> Self {
        Self {
            id: model.id.to_string(),
            name: model.name.clone(),
            position: model.position,
            swimlane: model.swimlane.clone(),
        }
    }
}

/// `GET /projects/{id}/boards`：项目看板列表。
pub async fn list_boards(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<BoardDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_member(&state.db, project_id, user_id).await?;
    let boards = repo::list_boards(&state.db, project_id).await?;
    Ok(Json(boards.iter().map(BoardDto::from).collect()))
}

/// 建看板请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardRequest {
    /// 名称（创建时必填）。
    pub name: Option<String>,
    /// 泳道：none / assignee / label。
    pub swimlane: Option<String>,
}

/// 校验泳道取值。
pub(super) fn valid_swimlane(value: &str) -> bool {
    ["none", "assignee", "label"].contains(&value)
}

/// `POST /projects/{id}/boards`：新建看板（管理员）。
pub async fn create_board(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(input): Json<BoardRequest>,
) -> Result<(StatusCode, Json<BoardDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_admin(&state.db, project_id, user_id).await?;
    let name = input.name.as_deref().unwrap_or_default().trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "看板名称需为 1 ~ 64 字符",
            vec![FieldError::new("name", "非法")],
        ));
    }
    let model = repo::create_board(&state.db, project_id, name, state.now()).await?;
    Ok((StatusCode::CREATED, Json(BoardDto::from(&model))))
}

/// `PATCH /boards/{id}`：重命名看板。
pub async fn rename_board(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Json(input): Json<BoardRequest>,
) -> Result<Json<BoardDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_admin(&state, &board, user_id).await?;
    let mut updated = board.clone();
    if let Some(raw) = input.name.as_deref() {
        let name = raw.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "看板名称需为 1 ~ 64 字符",
                vec![FieldError::new("name", "非法")],
            ));
        }
        updated = repo::rename_board(&state.db, &updated, name).await?;
    }
    if let Some(swimlane) = input.swimlane.as_deref() {
        if !valid_swimlane(swimlane) {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "泳道取值不合法",
                vec![FieldError::new("swimlane", "none/assignee/label")],
            ));
        }
        updated = repo::set_board_swimlane(&state.db, &updated, swimlane).await?;
    }
    Ok(Json(BoardDto::from(&updated)))
}

/// `DELETE /boards/{id}`：删除空看板。
pub async fn delete_board(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_admin(&state, &board, user_id).await?;
    if repo::board_column_count(&state.db, board_id).await? > 0 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "看板里还有列，无法删除",
            vec![FieldError::new("boardId", "请先清空看板")],
        ));
    }
    repo::delete_board(&state.db, board_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /boards/{id}/columns`：看板列。
pub async fn list_board_columns(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Vec<ColumnDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let columns = repo::list_columns_by_board(&state.db, board_id).await?;
    Ok(Json(columns.iter().map(ColumnDto::from).collect()))
}

/// `POST /boards/{id}/columns`：在看板下建列。
pub async fn create_board_column(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Json(input): Json<CreateColumnRequest>,
) -> Result<(StatusCode, Json<ColumnDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_editor(&state, &board, user_id).await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "列名称不合法",
            vec![FieldError::new("name", "非法")],
        ));
    }
    let model =
        repo::create_column(&state.db, board.project_id, board.id, name, state.now()).await?;
    Ok((StatusCode::CREATED, Json(ColumnDto::from(&model))))
}

/// `GET /projects/{id}/columns`。
pub async fn list_columns(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<ColumnDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_member(&state.db, project_id, user_id).await?;
    let columns = repo::list_columns(&state.db, project_id).await?;
    Ok(Json(columns.iter().map(ColumnDto::from).collect()))
}

/// 创建列请求。
#[derive(Debug, Deserialize)]
pub struct CreateColumnRequest {
    /// 名称。
    pub name: String,
}

/// `POST /projects/{id}/columns`。
pub async fn create_column(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(input): Json<CreateColumnRequest>,
) -> Result<(StatusCode, Json<ColumnDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_admin(&state.db, project_id, user_id).await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "列名称不合法",
            vec![FieldError::new("name", "非法")],
        ));
    }
    let board = repo::default_board(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_BOARD_NOT_FOUND", "默认看板不存在"))?;
    let model = repo::create_column(&state.db, project_id, board.id, name, state.now()).await?;
    Ok((StatusCode::CREATED, Json(ColumnDto::from(&model))))
}
