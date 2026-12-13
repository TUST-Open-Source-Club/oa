use super::*;

/// 卡片模板 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardTemplateDto {
    /// ID。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 标题。
    pub title: String,
    /// 描述。
    pub description_md: String,
    /// 创建时间。
    pub created_at: DateTime<FixedOffset>,
}

impl From<&crate::entity::card_template::Model> for CardTemplateDto {
    fn from(model: &crate::entity::card_template::Model) -> Self {
        Self {
            id: model.id.to_string(),
            name: model.name.clone(),
            title: model.title.clone(),
            description_md: model.description_md.clone(),
            created_at: model.created_at,
        }
    }
}

/// 新建模板请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardTemplateRequest {
    /// 名称。
    pub name: String,
    /// 卡片标题。
    pub title: String,
    /// 卡片描述。
    #[serde(default)]
    pub description_md: String,
}

/// `GET /boards/{id}/templates`：卡片模板列表。
pub async fn list_card_templates(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Vec<CardTemplateDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let templates = repo::list_card_templates(&state.db, board_id).await?;
    Ok(Json(templates.iter().map(CardTemplateDto::from).collect()))
}

/// `POST /boards/{id}/templates`：新建模板（编辑者）。
pub async fn create_card_template(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Json(input): Json<CardTemplateRequest>,
) -> Result<(StatusCode, Json<CardTemplateDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_editor(&state, &board, user_id).await?;
    let name = input.name.trim();
    let title = input.title.trim();
    if name.is_empty()
        || name.chars().count() > 64
        || title.is_empty()
        || title.chars().count() > 255
    {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "模板名称/标题不合法",
            vec![FieldError::new("name/title", "名称 1~64、标题 1~255")],
        ));
    }
    let model = repo::create_card_template(
        &state.db,
        board_id,
        name,
        title,
        &input.description_md,
        state.now(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(CardTemplateDto::from(&model))))
}

/// `DELETE /templates/{id}`：删除模板（编辑者）。
pub async fn delete_card_template(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(template_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let template = repo::find_card_template(&state.db, template_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_TEMPLATE_NOT_FOUND", "模板不存在"))?;
    let board = load_board(&state, template.board_id).await?;
    ensure_board_editor(&state, &board, user_id).await?;
    repo::delete_card_template(&state.db, template_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 从模板建卡请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FromTemplateRequest {
    /// 模板。
    pub template_id: Uuid,
    /// 覆盖标题。
    pub title: Option<String>,
}

/// `POST /columns/{id}/tasks/from-template`：用模板建卡。
pub async fn create_task_from_template(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(column_id): Path<Uuid>,
    Json(input): Json<FromTemplateRequest>,
) -> Result<(StatusCode, Json<TaskDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let column = repo::find_column(&state.db, column_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_COLUMN_NOT_FOUND", "看板列不存在"))?;
    let board = repo::find_board(&state.db, column.board_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_BOARD_NOT_FOUND", "看板不存在"))?;
    ensure_board_editor(&state, &board, user_id).await?;
    let template = repo::find_card_template(&state.db, input.template_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_TEMPLATE_NOT_FOUND", "模板不存在"))?;
    if template.board_id != board.id {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "模板不属于该看板",
            vec![FieldError::new("templateId", "模板不属于该看板")],
        ));
    }
    let title = input
        .title
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&template.title)
        .to_string();
    create_task_core(
        &state,
        user_id,
        board.project_id,
        column,
        CreateTaskRequest {
            title,
            description_md: Some(template.description_md),
            column_id: None,
            assignee_id: None,
            assignee_ids: None,
            priority: None,
            due_at: None,
            start_at: None,
            event_id: None,
        },
    )
    .await
}

/// 自动化规则 DTO。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationDto {
    /// ID。
    pub id: String,
    /// 触发。
    pub trigger: String,
    /// 动作。
    pub action: String,
    /// 参数标签。
    pub label_id: Option<String>,
}

impl From<&crate::entity::automation_rule::Model> for AutomationDto {
    fn from(model: &crate::entity::automation_rule::Model) -> Self {
        Self {
            id: model.id.to_string(),
            trigger: model.trigger.clone(),
            action: model.action.clone(),
            label_id: model.label_id.map(|id| id.to_string()),
        }
    }
}

/// 自动化规则请求。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRequest {
    /// 触发：task.completed / task.created。
    pub trigger: String,
    /// 动作：add_label / notify_assignees。
    pub action: String,
    /// add_label 的标签。
    pub label_id: Option<Uuid>,
}

/// `GET /boards/{id}/automations`：规则列表。
pub async fn list_automations(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
) -> Result<Json<Vec<AutomationDto>>, AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    repo::ensure_member(&state.db, board.project_id, user_id).await?;
    let rules = repo::list_automation_rules(&state.db, board_id).await?;
    Ok(Json(rules.iter().map(AutomationDto::from).collect()))
}

/// `POST /boards/{id}/automations`：新建规则（看板管理员）。
pub async fn create_automation(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(board_id): Path<Uuid>,
    Json(input): Json<AutomationRequest>,
) -> Result<(StatusCode, Json<AutomationDto>), AppError> {
    let user_id = user_id_of(&auth)?;
    let board = load_board(&state, board_id).await?;
    ensure_board_admin(&state, &board, user_id).await?;
    if !["task.completed", "task.created"].contains(&input.trigger.as_str()) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "触发条件不合法",
            vec![FieldError::new("trigger", "task.completed/task.created")],
        ));
    }
    if !["add_label", "notify_assignees"].contains(&input.action.as_str()) {
        return Err(AppError::unprocessable(
            "TASK_VALIDATION",
            "动作不合法",
            vec![FieldError::new("action", "add_label/notify_assignees")],
        ));
    }
    if input.action == "add_label" {
        let label_id = input.label_id.ok_or_else(|| {
            AppError::unprocessable(
                "TASK_VALIDATION",
                "add_label 需要 labelId",
                vec![FieldError::new("labelId", "不能为空")],
            )
        })?;
        let label = repo::find_label(&state.db, label_id)
            .await?
            .ok_or_else(|| AppError::not_found("TASK_LABEL_NOT_FOUND", "标签不存在"))?;
        if label.board_id != board.id {
            return Err(AppError::unprocessable(
                "TASK_VALIDATION",
                "标签不属于该看板",
                vec![FieldError::new("labelId", "跨看板")],
            ));
        }
    }
    let rule = repo::create_automation_rule(
        &state.db,
        board.id,
        &input.trigger,
        &input.action,
        input.label_id,
        state.now(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(AutomationDto::from(&rule))))
}

/// `DELETE /automations/{id}`：删除规则（看板管理员）。
pub async fn delete_automation(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(rule_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let user_id = user_id_of(&auth)?;
    let rule = repo::find_automation_rule(&state.db, rule_id)
        .await?
        .ok_or_else(|| AppError::not_found("TASK_AUTOMATION_NOT_FOUND", "规则不存在"))?;
    let board = load_board(&state, rule.board_id).await?;
    ensure_board_admin(&state, &board, user_id).await?;
    repo::delete_automation_rule(&state.db, rule_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 执行看板自动化规则。
pub(super) async fn run_automations(
    state: &SharedState,
    board: &board::Model,
    task: &task::Model,
    trigger: &str,
    actor: Uuid,
) {
    let Ok(rules) = repo::list_automation_rules(&state.db, board.id).await else {
        return;
    };
    for rule in rules.iter().filter(|rule| rule.trigger == trigger) {
        match rule.action.as_str() {
            "add_label" => {
                if let Some(label_id) = rule.label_id {
                    let _ = repo::attach_label(&state.db, task.id, label_id).await;
                }
            }
            "notify_assignees" => {
                let mut targets = repo::list_task_assignees(&state.db, task.id)
                    .await
                    .unwrap_or_default();
                if targets.is_empty() {
                    targets.extend(task.assignee_id);
                }
                targets.retain(|id| *id != actor);
                targets.sort();
                targets.dedup();
                enqueue_event(
                    state,
                    "task.rule_triggered",
                    actor,
                    targets,
                    task.id,
                    "自动化规则触发",
                    &task.title,
                    "normal",
                )
                .await;
            }
            _ => {}
        }
    }
}
