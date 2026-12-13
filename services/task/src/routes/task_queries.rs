use super::*;

/// 任务 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDto {
    /// ID。
    pub id: String,
    /// 项目。
    pub project_id: String,
    /// 列。
    pub column_id: String,
    /// 标题。
    pub title: String,
    /// 描述。
    pub description_md: String,
    /// 负责人（多负责人中的首个，兼容字段）。
    pub assignee_id: Option<String>,
    /// 负责人列表。
    pub assignee_ids: Vec<String>,
    /// 开始时间。
    pub start_at: Option<DateTime<FixedOffset>>,
    /// 状态：active/done/terminated。
    pub status: String,
    /// 优先级。
    pub priority: String,
    /// 截止时间。
    pub due_at: Option<DateTime<FixedOffset>>,
    /// 排序。
    pub position: i64,
    /// 完成时间。
    pub completed_at: Option<DateTime<FixedOffset>>,
    /// 更新时间。
    pub updated_at: DateTime<FixedOffset>,
    /// 标签。
    pub labels: Vec<LabelDto>,
    /// 封面附件。
    pub cover_attachment_id: Option<String>,
    /// 封面签名地址。
    pub cover_url: Option<String>,
    /// 前置依赖。
    pub blocked_by: Vec<BlockerDto>,
    /// 预估工时（分钟）。
    pub estimated_minutes: Option<i32>,
    /// 已登记工时（分钟）。
    pub spent_minutes: i64,
    /// 关联活动。
    pub event_id: Option<String>,
}

/// 前置任务摘要。
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BlockerDto {
    /// ID。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 状态。
    pub status: String,
}

impl From<&task::Model> for TaskDto {
    fn from(model: &task::Model) -> Self {
        Self {
            id: model.id.to_string(),
            project_id: model.project_id.to_string(),
            column_id: model.column_id.to_string(),
            title: model.title.clone(),
            description_md: model.description_md.clone(),
            assignee_id: model.assignee_id.map(|id| id.to_string()),
            assignee_ids: model
                .assignee_id
                .map(|id| id.to_string())
                .into_iter()
                .collect(),
            start_at: model.start_at,
            status: model.status.clone(),
            priority: model.priority.clone(),
            due_at: model.due_at,
            position: model.position,
            completed_at: model.completed_at,
            updated_at: model.updated_at,
            labels: Vec::new(),
            cover_attachment_id: model.cover_attachment_id.map(|id| id.to_string()),
            cover_url: None,
            blocked_by: Vec::new(),
            estimated_minutes: model.estimated_minutes,
            spent_minutes: 0,
            event_id: model.event_id.map(|id| id.to_string()),
        }
    }
}

/// 看板任务筛选参数。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardTaskQuery {
    /// 负责人。
    pub assignee_id: Option<Uuid>,
    /// 标签。
    pub label_id: Option<Uuid>,
    /// 关键词。
    pub q: Option<String>,
    /// 截止：overdue / today / week。
    pub due: Option<String>,
    /// 关联活动。
    pub event_id: Option<Uuid>,
}

/// `GET /boards/{id}/tasks`：看板任务（支持筛选）。
pub async fn list_board_tasks(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Query(query): Query<BoardTaskQuery>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let filter = repo::TaskFilter {
        assignee_id: query.assignee_id,
        label_id: query.label_id,
        keyword: query.q,
        due: query.due,
        event_id: query.event_id,
    };
    let tasks = repo::list_tasks_by_board(&state.db, board_id, &filter, state.now()).await?;
    let dtos = task_dtos(&state, &tasks).await?;
    Ok(Json(json!(dtos)))
}

/// `GET /boards/{id}/archived-tasks`：归档卡片。
pub async fn list_archived_tasks(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let tasks = repo::list_archived_tasks(&state.db, board_id).await?;
    let dtos = task_dtos(&state, &tasks).await?;
    Ok(Json(json!(dtos)))
}

/// 任务查询。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskQuery {
    /// 按列过滤。
    pub column_id: Option<Uuid>,
    /// 按负责人过滤。
    pub assignee_id: Option<Uuid>,
}

/// `GET /projects/{id}/tasks`。
pub async fn list_tasks(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(project_id): Path<Uuid>,
    Query(query): Query<TaskQuery>,
) -> Result<Json<Vec<TaskDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    repo::ensure_member(&state.db, project_id, user_id).await?;
    let tasks = repo::list_tasks(&state.db, project_id, query.column_id, query.assignee_id).await?;
    let items = task_dtos(&state, &tasks).await?;
    Ok(Json(items))
}

/// 加载负责人列表并构造 DTO。
pub(super) async fn task_dto(
    state: &SharedState,
    model: &task::Model,
) -> Result<TaskDto, AppError> {
    Ok(task_dtos(state, std::slice::from_ref(model))
        .await?
        .remove(0))
}

/// 批量加载关联数据，按输入顺序组装任务。
pub(super) async fn task_dtos(
    state: &SharedState,
    models: &[task::Model],
) -> Result<Vec<TaskDto>, AppError> {
    if models.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<_> = models.iter().map(|m| m.id).collect();
    let assignees = repo::assignees_for_tasks(&state.db, &ids).await?;
    let labels = repo::labels_for_tasks(&state.db, &ids).await?;
    let minutes = repo::spent_minutes_for_tasks(&state.db, &ids).await?;
    let blockers = repo::blockers_for_tasks(&state.db, &ids).await?;
    let mut dtos = Vec::with_capacity(models.len());
    for model in models {
        let mut dto = TaskDto::from(model);
        if let Some(assignees) = assignees.get(&model.id) {
            let mut ordered = assignees.clone();
            if let Some(primary) = model.assignee_id {
                if let Some(pos) = ordered.iter().position(|id| *id == primary) {
                    if pos > 0 {
                        ordered[..=pos].rotate_right(1);
                    }
                }
            }
            dto.assignee_ids = ordered.iter().map(|id| id.to_string()).collect();
            dto.assignee_id = ordered.first().map(|id| id.to_string());
        }
        if let Some(rows) = labels.get(&model.id) {
            dto.labels = rows.iter().map(LabelDto::from).collect();
        }
        dto.spent_minutes = minutes.get(&model.id).copied().unwrap_or_default();
        dto.blocked_by = blockers
            .get(&model.id)
            .into_iter()
            .flatten()
            .map(|row| BlockerDto {
                id: row.id.to_string(),
                title: row.title.clone(),
                status: row.status.clone(),
            })
            .collect();
        if let Some(attachment_id) = model.cover_attachment_id {
            if let Ok(token) = sign_attachment_token(&state.config.internal_secret, attachment_id) {
                dto.cover_url = Some(format!(
                    "/api/v1/task/attachments/{attachment_id}/file?token={token}"
                ));
            }
        }
        dtos.push(dto);
    }
    Ok(dtos)
}

/// `GET /tasks/{id}`。
pub async fn get_task(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(task_id): Path<Uuid>,
) -> Result<Json<TaskDto>, AppError> {
    let user_id = user_id_of(&auth)?;
    let model = load_task_for_member(&state, user_id, task_id).await?;
    Ok(Json(task_dto(&state, &model).await?))
}

/// 我的任务查询。
#[derive(Debug, Deserialize)]
pub struct MyTaskQuery {
    /// overdue / today / week（空 = 全部未完成）。
    pub due: Option<String>,
}

/// `GET /my/tasks`。
pub async fn my_tasks(
    State(state): State<SharedState>,
    auth: AuthUser,
    Query(query): Query<MyTaskQuery>,
) -> Result<Json<Vec<TaskDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    let now = state.now();
    let (due_before, only_open) = match query.due.as_deref() {
        Some("overdue") => (Some(now), true),
        Some("today") => (Some(now + Duration::days(1)), true),
        Some("week") => (Some(now + Duration::days(7)), true),
        _ => (None, true),
    };
    let items = repo::my_tasks(&state.db, user_id, due_before, only_open).await?;
    let dtos = task_dtos(&state, &items).await?;
    Ok(Json(dtos))
}
